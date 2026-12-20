//! The parent sends trusted native events and separately labeled renderer
//! requests. Only the parent can complete a native operation. Input and output
//! use dedicated threads so a waiting picker cannot stall other windows.
use super::{Config, MAX_FRAME, Service, text};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{self, BufRead, Read, Write},
    sync::mpsc::{SyncSender, sync_channel},
    thread,
};
use tokio::sync::{mpsc, oneshot};

type Reply = oneshot::Sender<Result<Value>>;
pub(super) struct Bridge {
    out: SyncSender<Value>,
    sequence: Cell<u64>,
    waiting: RefCell<HashMap<u64, Reply>>,
}

impl Bridge {
    fn new(out: SyncSender<Value>) -> Self {
        Self {
            out,
            sequence: Cell::new(0),
            waiting: RefCell::default(),
        }
    }
    #[cfg(test)]
    pub fn fixture() -> Self {
        Self::new(sync_channel(1).0)
    }
}

struct Pending<'a>(&'a Bridge, u64);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.waiting.borrow_mut().remove(&self.1);
    }
}

impl Service {
    #[cfg(test)]
    pub(super) fn fixture_frames(&mut self) -> std::sync::mpsc::Receiver<Value> {
        let (tx, rx) = sync_channel(128);
        std::rc::Rc::get_mut(&mut self.0)
            .expect("configure before cloning the test service")
            .bridge
            .out = tx;
        rx
    }
    #[cfg(test)]
    pub(super) fn fixture_reply(&self, id: u64, payload: Value) {
        self.handle_frame(json!({"type":"result","id":id,"payload":payload}))
            .unwrap();
    }
    fn write(&self, frame: Value) {
        if !self.closing.is_cancelled() && self.bridge.out.try_send(frame).is_err() {
            #[cfg(not(test))]
            self.closing.cancel();
        }
    }
    pub(super) fn post(&self, action: &str, payload: Value) {
        self.write(json!({"type":"native","action":action,"payload":payload}));
    }
    pub(super) fn publish_to(&self, surface: &str, action: &str, payload: Value) {
        self.write(json!({"type":"event","surface":surface,"action":action,"payload":payload}));
    }
    pub(super) fn publish(&self, action: &str, payload: Value) {
        self.publish_to("main", action, payload);
    }

    pub(super) async fn native(&self, action: &str, payload: Value) -> Result<Value> {
        #[cfg(test)]
        {
            let key = text(&payload["id"]).to_owned();
            match action {
                "credentialRead" => return Ok(json!({"secret":self.secrets.borrow().get(&key)})),
                "credentialWrite" => {
                    self.secrets
                        .borrow_mut()
                        .insert(key, text(&payload["secret"]).to_owned());
                    return Ok(json!({"ok":true}));
                }
                "credentialDelete" => {
                    self.secrets.borrow_mut().remove(&key);
                    return Ok(json!({"ok":true}));
                }
                _ => {}
            }
        }
        ensure!(
            !self.closing.is_cancelled() && self.bridge.waiting.borrow().len() < 1024,
            "Service unavailable"
        );
        let id = self.bridge.sequence.get() + 1;
        self.bridge.sequence.set(id);
        let (tx, rx) = oneshot::channel();
        self.bridge.waiting.borrow_mut().insert(id, tx);
        let _pending = Pending(&self.bridge, id);
        self.write(json!({"type":"native","id":id,"action":action,"payload":payload}));
        tokio::select! {
            result=rx=>result?,
            _=self.closing.cancelled()=>bail!("Launcher is closing")
        }
    }

    fn handle_frame(&self, mut frame: Value) -> Result<()> {
        match text(&frame["type"]) {
            "shutdown" => self.closing.cancel(),
            "result" => {
                if let Some(id) = frame["id"].as_u64()
                    && let Some(reply) = self.bridge.waiting.borrow_mut().remove(&id)
                {
                    let result = if let Some(reason) = frame["error"].as_str() {
                        Err(anyhow::anyhow!("{}", reason))
                    } else {
                        Ok(frame["payload"].take())
                    };
                    let _ = reply.send(result);
                }
            }
            "event" => {
                let payload = frame["payload"].take();
                self.receive_event(text(&frame["action"]), payload);
            }
            "invoke" => {
                let Some(id) = frame["id"].as_u64().filter(|n| *n < 1 << 53) else {
                    return Ok(());
                };
                let payload = frame["payload"].take();
                let surface = text(&frame["surface"]);
                let action = text(&frame["action"]);
                if !self.authorize(surface, action, &payload) {
                    self.deny(surface, id);
                    return Ok(());
                }
                let service = self.clone();
                self.spawn(async move {
                    let surface=text(&frame["surface"]);
                    let action=text(&frame["action"]);
                    if !service.authorize(surface,action,&payload) {
                        service.deny(surface,id);
                        return;
                    }
                    let result=Box::pin(service.invoke(surface,action,payload)).await;
                    let response=match result {
                        Ok(data)=>json!({"type":"reply","surface":surface,"id":id,"payload":data}),
                        Err(e) if action.starts_with("docker-manager:")=>
                            json!({"type":"reply","surface":surface,"id":id,"payload":super::public_error(&e)}),
                        Err(_)=>json!({"type":"reply","surface":surface,"id":id,"error":"Launcher could not complete this request."}),
                    };
                    service.write(response);
                });
            }
            _ => bail!("Unknown frame"),
        }
        Ok(())
    }
    fn deny(&self, surface: &str, id: u64) {
        self.write(json!({"type":"reply","surface":surface,"id":id,"error":"This action is unavailable in this window."}));
    }
}

fn read_frame(input: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<Value> {
    buffer.clear();
    let n = input.take(MAX_FRAME + 1).read_until(b'\n', buffer)?;
    ensure!(n > 0 && n as u64 <= MAX_FRAME && buffer.last() == Some(&b'\n'));
    Ok(serde_json::from_slice(buffer)?)
}

pub(super) async fn serve(cfg: Config) -> Result<()> {
    let (tx, mut incoming) = mpsc::channel(32);
    let (outgoing, rx) = sync_channel::<Value>(512);
    let svc = Service::new(cfg, Bridge::new(outgoing));
    let stop = svc.closing.clone();
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut bytes = Vec::new();
        while let Ok(frame) = read_frame(&mut input, &mut bytes) {
            if tx.blocking_send(frame).is_err() {
                break;
            }
        }
    });
    thread::spawn(move || {
        let mut output = io::stdout().lock();
        let mut buffer = Vec::new();
        for frame in rx {
            buffer.clear();
            if serde_json::to_writer(&mut buffer, &frame).is_err()
                || buffer.len() as u64 >= MAX_FRAME
            {
                break;
            }
            buffer.push(b'\n');
            if output
                .write_all(&buffer)
                .and_then(|_| output.flush())
                .is_err()
            {
                break;
            }
        }
        stop.cancel();
    });
    // No startup side effects just from selecting the private command line.
    ensure!(incoming.recv().await == Some(json!({"type":"start"})));
    let app = svc.clone();
    svc.spawn(async move{
        if app.start_service().await.is_err() {
            app.post("startup.error",json!({"message":"Launcher could not initialize. Check the installation and try again."}));
        }
    });
    loop {
        tokio::select! {
            biased;
            _=svc.closing.cancelled()=>break,
            frame=incoming.recv()=>{
                let Some(frame)=frame else{break};
                if svc.handle_frame(frame).is_err(){break}
            }
        }
    }
    svc.closing.cancel();
    svc.bridge.waiting.borrow_mut().clear();
    svc.shutdown_service().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_partial_and_malformed_frames() {
        for bytes in [b"{}".as_slice(), b"{]\n", b""] {
            assert!(read_frame(&mut &bytes[..], &mut Vec::new()).is_err());
        }
    }
    #[test]
    fn unexpected_failures_are_private() {
        let e = anyhow::anyhow!("private test value");
        assert!(
            !super::super::public_error(&e)
                .to_string()
                .contains("private")
        );
    }
}

//! Scoped image operations. An update may leave its previous digest dangling.
//! Remove only that digest, only after a confirmed replacement, without force.
use super::{Operation, Service, catalog, code, dashboard::array, engine::Engine, error, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn by_tag<'a>(images: &'a Value, tag: &str) -> Option<&'a Value> {
    array(images).iter().find(|i| i["tag"] == tag)
}

fn replaced(images: &Value, old: &str, repo: &str, tag: &str) -> bool {
    !old.is_empty()
        && array(images)
            .iter()
            .any(|i| i["imageRepo"] == repo && i["tag"] == tag && !text(&i["imageId"]).is_empty())
        && array(images).iter().all(|i| i["imageId"] != old)
}

impl Service {
    pub(super) async fn pull_image(
        &self,
        engine: &Engine,
        image: &str,
        op: &Operation,
        suffix: &str,
    ) -> Result<()> {
        let canceled = || error("OP_CANCELED", "Canceled");
        op.progress(json!({"message":format!("Downloading{suffix}"),"downloadProgress":0,"extractProgress":0,
            "progress":null,"canCancel":true}));
        let opts = tokio::select! {
            _=op.cancel.cancelled()=>return Err(canceled()),
            result=self.pull_options(image)=>result?
        };
        let result = engine
            .pull(image, &opts, op.cancel.clone(), |event| {
                op.pull_progress(&event, suffix)
            })
            .await?;
        ensure!(
            result["status"] != "aborted_client" && !op.cancel.is_cancelled(),
            canceled()
        );
        op.progress(
            json!({"downloadProgress":100,"extractProgress":100,"progress":100,"canCancel":false}),
        );
        Ok(())
    }

    pub(super) async fn pull_backend(
        &self,
        engine: &Engine,
        tag: &str,
        op: &Operation,
    ) -> Result<()> {
        let before = engine
            .call("listLocalImages", json!([self.image_repo]))
            .await
            .unwrap_or_default();
        let old = by_tag(&before, tag).map_or("", |i| text(&i["imageId"]));
        self.pull_image(engine, &format!("{}:{tag}", self.image_repo), op, "")
            .await?;
        if !old.is_empty()
            // Removing by digest can also untag the final reference in a
            // completely different repository, even without force.
            && let Ok(after) = engine.call("listLocalImages", json!([])).await
            && replaced(&after, old, &self.image_repo, tag)
        {
            let _ = engine
                .call("removeLocalImage", json!([old,{"force":false}]))
                .await;
        }
        Ok(())
    }

    pub(super) async fn image_action(&self, action: &str, body: &Value) -> Result<Value> {
        let raw = text(&body["tag"]);
        if action == "removeInstalledImage" {
            let tag = catalog::activate_tag(raw)?;
            self.require_idle()?;
            let engine = self.engine().await?;
            let images = engine
                .call("listLocalImages", json!([self.image_repo]))
                .await?;
            let item = by_tag(&images, tag)
                .filter(|i| !text(&i["imageRef"]).is_empty())
                .ok_or_else(|| error("NOT_INSTALLED", "This version is not available locally."))?;
            engine.call("removeLocalImage",json!([item["imageRef"],{"force":false}])).await
                .map_err(|err|if code(&err)=="CONFLICT"{error("IMAGE_IN_USE","This version is still used by an Instance. Delete the Instance first, then remove the version.")}else{err})?;
            let _ = self.refresh_state(false).await;
            return Ok(json!({"removed":true,"tag":tag}));
        }
        let tag = catalog::install_tag(raw)?;
        let target = tag.to_string();
        let update = body["operationType"] == "update";
        self.operation(if update{"update"}else{"install"},tag,text(&body["presentation"]),move|app,op|async move{
            op.progress(json!({"message":if update{"Checking for updates"}else{"Checking availability"},"progress":null}));
            let engine=app.engine().await?;
            app.check_installability(&target).await?;
            app.pull_backend(&engine,&target,&op).await?;
            op.progress(json!({"message":"Completed"}));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_cleanup_requires_a_new_digest_and_no_surviving_reference() {
        let mut items = json!([{"imageRepo":"a0","tag":"latest","imageId":"new"}]);
        assert!(!replaced(&items, "old", "other", "latest"));
        assert!(replaced(&items, "old", "a0", "latest"));
        assert!(!replaced(&items, "old", "a0", "v1.0"));
        assert!(!replaced(&items, "new", "a0", "latest"));
        items
            .as_array_mut()
            .unwrap()
            .push(json!({"imageRepo":"team/archive","tag":"keep","imageId":"old"}));
        assert!(!replaced(&items, "old", "a0", "latest"));
    }
}

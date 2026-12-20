# Docker Log Processor (DockerInterface Extension)

This repo includes a small, reusable log processor for Dockerode-based containers.

It provides:
- read-once snapshots (last N lines, bounded)
- follow mode with initial burst (last N lines) + live streaming
- per-line callbacks with clean line splitting
- bounded internal buffering for partial lines and mux frames
- `AbortSignal` cancellation
- pause/resume control (for UI backpressure patterns)

Code:
- `shell/docker_adapter/impl/DockerodeLogProcessor.mjs` (core stream processing)
- `shell/docker_adapter/impl/DockerodeDocker.mjs` (implements the interface methods)
- `shell/docker_adapter/DockerInterface.mjs` (declares the interface)

## Concepts

Docker logs behave differently depending on whether the container was started with a TTY:
- `Config.Tty: true`: the logs stream is plain bytes (single stream).
- `Config.Tty: false`: Docker emits multiplexed stdout/stderr frames with an 8-byte header per frame.

The processor inspects the container to detect TTY, then either:
- splits UTF-8 data into lines directly (TTY)
- demuxes frames (stdout/stderr) and then splits each stream into lines (non-TTY)

## API Surface

These methods are exposed via `DockerInterface` (and implemented by `DockerodeDocker`):

- `readContainerLogs(containerId, options)`
  - read-once snapshot, returns `{ mode: 'snapshot', lines, aborted }`
- `followContainerLogs(containerId, options)`
  - follow mode, returns `{ mode: 'follow', stop, done, control }`

### LogLineEvent

Each emitted or returned line is:

```js
{
  stream: 'stdout' | 'stderr',
  line: string,
  partial?: boolean, // true if flushed without a trailing '\n' (end/stop/guard)
}
```

## Options

### Common options

- `maxLines`: number
  - snapshot: maximum lines returned (and passed as Docker `tail`)
  - follow: initial burst size (passed as Docker `tail`)
- `includeStderr`: boolean (default `true`)
- `timestamps`: boolean (default `false`)
- `signal`: `AbortSignal`
  - follow: abort stops the stream
  - snapshot: abort stops reading and returns `aborted: true` with whatever was collected
- `maxPartialBytes`: number (default `1 << 20`)
  - bounds the partial line buffer; if exceeded, the current partial is force-emitted as `{ partial: true }`
- `maxMuxBufferBytes`: number (default `8 << 20`)
  - bounds the internal demux buffer for non-TTY containers
- `flushPartialOnEnd`: boolean (default `true`)
  - if true, flushes the remaining partial line as `{ partial: true }` on end/stop

### Follow-only callbacks

You can provide callbacks either directly or under `callbacks`:

```js
{
  callbacks: {
    onLine: (evt) => {},
    onError: (err) => {},
    onEnd: () => {},
  }
}
```

Or:

```js
{
  onLine: (evt) => {},
  onError: (err) => {},
  onEnd: () => {},
}
```

## Worker examples

Docker access stays in the private Node worker. The Launcher renderer receives bounded snapshots through a named action.

### 1) Read-once snapshot for diagnostics (search for error patterns)

```js
import { DockerInterface } from './DockerInterface.mjs';

const docker = await DockerInterface.get();
const { lines, aborted } = await docker.readContainerLogs(containerId, {
  maxLines: 500,
  includeStderr: true,
  timestamps: true,
});

if (!aborted) {
  const errorLines = lines.filter(({ line }) => /error|fatal|panic/i.test(line));
  // show errorLines in UI, attach to bug report, etc.
}
```

### 2) Follow logs for a live viewer (AbortController lifecycle)

```js
import { DockerInterface } from './DockerInterface.mjs';

const docker = await DockerInterface.get();
const viewAbort = new AbortController();

const { stop, done, control } = await docker.followContainerLogs(containerId, {
  maxLines: 200, // initial burst
  signal: viewAbort.signal,
  callbacks: {
    onLine: (evt) => {
      // Consume lines in the worker. Pause the stream if the consumer falls behind.
    },
    onError: (err) => {
      // forward an error banner / status
    },
    onEnd: () => {
      // mark the viewer as ended
    },
  }
});

// On view dispose:
viewAbort.abort(new Error('Log view closed'));
await done;
```

Notes:
- `stop()` is immediate (destroys the stream) and resolves `done`.
- `control.pause()` and `control.resume()` are useful for backpressure patterns.

### 3) Read a bounded snapshot in the Launcher

The log viewer uses the named action provided by `app/docker_manager.js`. This resolves the selected container and sanitizes its output in the worker. Keep stream handles, abort signals and controls inside the adapter.

```js
const result = await window.dockerManagerActions.getLocalInstanceLogs(containerId, { maxLines: 200 });
```

### 4) Read-once with timeout + user cancel (AbortSignal.any)

```js
import { DockerInterface } from './DockerInterface.mjs';

const docker = await DockerInterface.get();
const user = new AbortController();
const timeout = AbortSignal.timeout(2000);
const signal = AbortSignal.any([user.signal, timeout]);

const res = await docker.readContainerLogs(containerId, { maxLines: 500, signal });
// res.aborted is true if either signal fired while reading
```

## Limitations

- Some Docker logging drivers do not support `docker logs`; in that case, Dockerode will error and the caller should surface a diagnostic to the user.
- If a container emits extremely long text without newlines, `maxPartialBytes` forces a flush to keep memory bounded. The emitted line will have `partial: true`.

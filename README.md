# zest-host

Rust crates that scan for audio plugins, run them and show their windows on Linux. Formats: CLAP, VST3, VST2, LV2 and LADSPA.

Used by [ZestBay](https://github.com/lemonxah/zestbay).

| Crate | Contents |
|---|---|
| `zest-host` | Scanning, loading, processing, parameters, presets, saved state and plugin windows. Also the program `zest-plugin-host`, which runs one plugin or lists the installed ones |
| `zest-host-ipc` | Starts a plugin process and exchanges audio, MIDI and parameters with it through shared memory. Contains no plugin loading code |
| `zestbay-ui-toolkit` | X11 windows that hold a plugin window, and GTK3 loaded while running |

## Use

```toml
[dependencies]
zest-host = { git = "https://github.com/lemonxah/zest-host", rev = "<commit>" }
```

A program can use the crates in two ways:

- **In the same process:** load plugins through `zest_host::instance`, or through the module of one format, such as `zest_host::clap`. A plugin that crashes ends the program.
- **In a separate process:** depend on `zest-host-ipc` only. Start `zest-plugin-host`, or any program that calls `zest_host::process::run`, with `PluginProcess::start`. List the installed plugins with `zest_host_ipc::scan`. A plugin that crashes ends its own process, and the program receives `Event::Exited`.

## Build

Needs Rust 1.97 or newer, a C compiler, `pkg-config`, clang, lilv, the LV2 headers and libX11. The tests also need `ladspa.h`.

```sh
cargo build --workspace
cargo test --workspace
```

To build another program against a local copy of this repository, without changing its `Cargo.toml`:

```sh
cargo build \
  --config 'patch."https://github.com/lemonxah/zest-host".zest-host.path="../zest-host/crates/zest-host"' \
  --config 'patch."https://github.com/lemonxah/zest-host".zest-host-ipc.path="../zest-host/crates/zest-host-ipc"' \
  --config 'patch."https://github.com/lemonxah/zest-host".zestbay-ui-toolkit.path="../zest-host/crates/ui-toolkit"'
```

This changes the program's `Cargo.lock`. Restore it before committing.

## Limits

- Linux only. Plugin windows need X11 or XWayland.
- Plugins see the host name "ZestBay".
- The crates are not on crates.io, and their interface can change between commits.

## Licence

MIT. See [LICENSE](LICENSE).

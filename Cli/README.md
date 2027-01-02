# AndRove CLI

Terminal interface that lives next to the Android app in this repository. Same session, profile, and script workflows; controlled from a text menu.

```sh
cd Cli
chmod +x androve
./androve
```

Build and install notes: [BUILD_PATHS.md](BUILD_PATHS.md).

Data defaults to `~/.androve`. Override with `ANDROVE_HOME`. Point `ANDROVE_WORKER` at the session worker binary if it is not under `~/.androve/bin/`.

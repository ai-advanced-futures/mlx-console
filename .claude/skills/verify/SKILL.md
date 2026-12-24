---
name: verify
description: Runs mlx-console with real models in its own home folder, and uses its screen and its addresses. Use it to check a change in the real app.
---

# Check mlx-console in the real app

The user can have a running mlx-console, and the app stops programs with signals. For this reason, your
copy needs its own home folder, its own ports, and a closed area of macOS. The `stage` example makes the
closed area itself.

## Start the app

1. Build the program and the tool that uses the screen:

   ```
   cargo build --release --bin mlx-console --example stage
   ```

2. Make the home folder. Its name must be short, because a socket path has at most 104 characters:

   ```
   export V=$(mktemp -d /tmp/mlxc-XXXXXX)
   export STAGE_ENV="HF_HUB_CACHE=$HOME/.cache/huggingface/hub UV_CACHE_DIR=$HOME/.cache/uv"
   mkdir -p $V/.config/mlx-console
   printf '[system1]\nports = [18001, 18002]\n[inference]\nports = [18003]\n' > $V/.config/mlx-console/config.toml
   ```

3. Open the screen. It starts the server, and the list of the System 1 models opens:

   ```
   target/release/examples/stage 160x45 live:$V "wait:On this Mac" text
   ```

4. Choose two small models. Take them from "On this Mac", because the app downloads all others, and a
   download needs the permission of the user. Put their names in `SYSTEM1` and `INFERENCE`:

   ```
   target/release/examples/stage 160x45 live:$V "wait:On this Mac" paste:$SYSTEM1 press:enter sleep:300 paste:$INFERENCE press:enter sleep:300 text
   ```

5. Wait until both models are ready:

   ```
   curl -sf --retry 90 --retry-delay 1 --retry-all-errors http://127.0.0.1:18001/health http://127.0.0.1:18003/health
   ```

## Use the app

Send the two requests from `README.md`, with the ports 18001 and 18003. To see the screen during the
work, take a picture:

```
target/release/examples/stage 160x45 live:$V sleep:1500 "shot:$V/work.png*2"
```

`examples/stage.rs` lists all steps, such as `press:l`, `click:10,5`, and `resize:60x20`.

These parts are worth a check:

- A choice goes to `config.toml`, and then the list of the other column opens.
- `press:q` closes only the screen, and the models still answer.
- The next start loads the same two models and asks nothing.
- A stream ends with `data: [DONE]`, and the screen shows the tokens for each second.
- Broken JSON, an unknown path, and a chat request to a System 1 port get a clear answer.
- `stop` leaves no program, also while a model starts.

## Stop the app

```
export AREA='(version 1)(allow default)(deny signal)(allow signal (target same-sandbox))(allow process-exec (with no-sandbox) (literal "/bin/ps"))'
HOME=$V sandbox-exec -p "$AREA" target/release/mlx-console stop
ps -axo pid,command | grep "$V" | grep -v grep
rm -r "$V"
```

The third line must show nothing. Do not use `pkill` or `killall`, because they also stop the models of
the user.

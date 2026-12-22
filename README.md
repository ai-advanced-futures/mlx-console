# mlx-console

A terminal app that starts, watches, and stops local MLX models on a Mac.
It runs one decision model (Clef) and one chat model (Qwen).

## What you need

- A Mac with Apple silicon.
- A large quantity of memory. The chat model alone uses 37 to 44 GB.
  We use it on a Mac with 128 GB.
- Free disk space for three large model downloads.
- [Homebrew](https://brew.sh).

## Install

```
$ git clone https://github.com/404pilo/mlx-console.git
$ cd mlx-console
$ ./apply.sh --check
$ ./apply.sh
```

`apply.sh` installs `uv` and `macmon`, makes the Python environment, links
`~/.local/bin/mlx-console`, and downloads the models. `--check` shows what will
change and changes nothing.

Keep this folder after the install. The command link points into it.
Add `~/.local/bin` to your `PATH`.

## Use

```
$ mlx-console
```

| Key | Action |
|---|---|
| `tab` | Select the other panel |
| `s` | Stop or start the selected model |
| `v` | Change between `clef` and `clef-flash` |
| `q`, `ctrl+c` | Stop all models and free the memory |

| Model | Address |
|---|---|
| `clef` | `http://127.0.0.1:8001` |
| `clef-flash` | `http://127.0.0.1:8002` |
| `qwen-chat` | `http://127.0.0.1:8003/v1` |

The panel titles also show `tailnet_port` from `models.toml`. This number is for
remote access with Tailscale. This repository does not set that up.

To change a model, edit `models.toml` and run `./apply.sh` again.
Logs are in `~/Library/Logs/mlx-console/`.

## Security

The model servers have no login. They listen only on your own Mac.
The Clef model code downloads image URLs that a request contains.

## Tests

```
$ uv run --frozen pytest -q
```

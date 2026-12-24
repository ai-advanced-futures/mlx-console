# mlx-console

mlx-console runs two MLX models on your Mac: one makes decisions (System 1), and one writes text (inference).
You choose the models on one screen. Other programs call them at local addresses.

![The screen of mlx-console. A bar shows the memory of the two models and of the other apps. Below it, two columns show the model, its addresses, its speed, a chart, and the last requests.](assets/screen.png)

The numbers in this picture are test data.

## What you need

- A Mac with Apple silicon and macOS 14 or later.
- [Homebrew](https://brew.sh).
- Memory for the models that you choose. The model list tells you which models fit.
- 1 GB of free disk space for the Python packages, and more space for the models.

## Install

```
$ git clone https://github.com/ai-advanced-futures/mlx-console.git
$ cd mlx-console
$ ./apply.sh --check
$ ./apply.sh
```

`./apply.sh` builds the program and links `~/.local/bin/mlx-console` to it.
If Rust or `uv` is missing, it installs them with Homebrew.
`--check` shows the changes and makes none.

Keep this folder after the install, because the link points into it.
Add `~/.local/bin` to your `PATH`.
To get a later version, run `git pull` and `./apply.sh` in this folder, and then `mlx-console stop`.
The next start uses that version.

## Use

```
$ mlx-console
```

The first time, no model runs, and the list of the System 1 models is open. To choose the two models,
do these steps:

1. Select a System 1 model with the arrow keys, and press `enter`. The list of the inference models opens.
2. Select an inference model, and press `enter`.

The app saves your choice and starts the same models the next time.
Before the first model starts, the app installs the Python packages that run the models.
To use another model later, press `enter` to open the list again.

The list has the models on your Mac and popular models on Hugging Face. To find more, type a part of a
name, or paste the address of a model page. The app downloads a model that is not on your Mac, and then
starts it. You can stop a download and continue it later. After a lost connection or a restart of the
app, a download continues by itself.

The bar at the top shows the memory that the selected model needs. The list marks each model that is
`tight` (your other apps can become slow) or `too large`.

The models continue when you close the screen. To stop them, press `Q` two times or run `mlx-console stop`.

The following table lists the keys. You can also use the mouse.

| Key | Action |
|---|---|
| `enter` | Choose a model |
| `tab` | Go to the other column |
| `s` | Stop or start the model |
| `r` | Start the model again |
| `l` | Show the log |
| `c` | Copy the address |
| `up`, `down` | Look at one request |
| `e` | Open the settings |
| `?` | Show the help |
| `q` | Close the screen |
| `Q`, two times | Stop the models and close the screen |

The following table lists the commands for scripts and for a Mac without a screen.

| Command | Action |
|---|---|
| `mlx-console status` | Show the models and their addresses |
| `mlx-console status --json` | Show all values as JSON |
| `mlx-console serve` | Run the models without the screen |
| `mlx-console stop` | Stop the models and free the memory |

## Call the models

The following table lists the addresses.

| Model | Address |
|---|---|
| System 1 | `http://127.0.0.1:8001` and `http://127.0.0.1:8002` |
| Inference | `http://127.0.0.1:8003/v1` |

The two System 1 addresses give the same model. A request can contain any model name, because each
address has one model. While a model starts, a request waits for it for 2 minutes at most.
`GET /health` tells you if a model is ready.

To get decisions, send a text and one or more questions:

```
$ curl http://127.0.0.1:8001/v1/systemone -d '{
    "state": "I paid two times for one order. Please help me today.",
    "questions": {
      "angry": {"type": "noul", "instructions": "Is the customer angry?"},
      "urgent": {"type": "score", "instructions": "How urgent is it?", "criteria": ["not urgent", "soon", "now"]},
      "team": {"type": "choice", "instructions": "Which team must help?",
               "criteria": {"payments": "Money or an invoice", "delivery": "A parcel"}}
    }
  }'
```

A `noul` answer is the probability of "yes". A `score` answer is a number on the scale of its
`criteria`, and 0 is the first text. A `choice` answer is one of the names.

To get text, use the OpenAI API of the inference model:

```
$ curl http://127.0.0.1:8003/v1/chat/completions -d '{
    "messages": [{"role": "user", "content": "Write one sentence about the sea."}]
  }'
```

## Settings

All settings are in `~/.config/mlx-console/config.toml`. The app makes this file at the first start and
applies a change when you save it. You can set these things:

- The models, their addresses, and their options.
- Your own server program in place of the built-in one.
- The keys, the mouse, the motion, and the colors. Themes are in `~/.config/mlx-console/themes/`.
- More model folders, and the memory that must stay free.
- The web pages that can call the models.

If the file has an error, the screen shows its line, and the last correct settings stay in use.

Over SSH, the app does not know if your terminal has all colors, so it uses 256 of them. To use all
colors, run `COLORTERM=truecolor mlx-console`.

Logs are in `~/Library/Logs/mlx-console/`.

## Security

The model servers have no login. They listen only on your own Mac.
If you change `host` in the settings or forward a port, other computers can use your models.

Some System 1 models, such as Clef, contain their own Python program, and the app runs it.
Use only models from people that you trust.
A System 1 request can contain the address of an image. The model program then downloads this image.

## Develop

```
$ cargo test
```

The tests start the real program with small test models, a test copy of the Hugging Face API, and a
test terminal. They do not need a network connection or a large model. macOS does not let a test send a
signal to another program, so the tests cannot stop your apps.

To run the tests of one part, add its name: `apply`, `downloads`, `models`, `requests`, `screen`, or
`settings`. To search for rare errors, give the random tests a number:

```
$ cargo test requests::
$ SEED=7 cargo test random
```

To use the screen from a script and take a picture of it, run the `stage` example:

```
$ cargo run --example stage -- 140x40 busy sleep:1200 'shot:assets/screen.png*2'
```

After the size and the scene, you can add steps such as `press:enter`, `click:10,5`, and `text`.
`examples/stage.rs` lists all steps.

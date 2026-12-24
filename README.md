# mlx-console

mlx-console runs two [MLX](https://github.com/ml-explore/mlx) models on your Mac: **System 1** makes decisions, and
**Inference** writes text. You choose both on one screen, and your programs call them at local addresses.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screen-light.png">
  <img src="docs/screen-dark.png" alt="The screen of mlx-console: a bar shows the memory of each model, and two columns show the speed, a chart, and the last requests.">
</picture>

<sub>The names and numbers in the pictures are test data.</sub>

## Install

You need a Mac with Apple silicon, macOS 14 or later, and [Homebrew](https://brew.sh).

```console
$ git clone https://github.com/ai-advanced-futures/mlx-console.git
$ cd mlx-console
$ ./apply.sh
```

`apply.sh` installs Rust and `uv` if they are missing, builds the app, and adds the command `mlx-console`. The command
runs the app from this folder, so keep the folder. To update the app, run `git pull` and `./apply.sh`.

## Use

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/models-light.png">
  <img src="docs/models-dark.png" align="right" width="420" alt="The model list: models on this Mac and on Hugging Face, each with its size and a word that tells if it fits.">
</picture>

```console
$ mlx-console
```

1. Select a System 1 model, and press <kbd>enter</kbd>.
2. Select an inference model, and press <kbd>enter</kbd>.

The list shows which models fit in your memory. To find more models on Hugging Face, type a name. The app downloads
your choice if necessary, and it starts the same two models the next time.

The models continue when you close the screen with <kbd>q</kbd>. To stop them, press <kbd>Q</kbd> two times.
To see all keys, press <kbd>?</kbd>.

<br clear="right">

These commands work without the screen:

```console
$ mlx-console serve            # Run the models in this terminal
$ mlx-console status           # Show the models and their addresses
$ mlx-console status --json    # Show all values as JSON
$ mlx-console stop             # Stop the models and free the memory
```

## Call the models

**Inference** has the OpenAI API at `http://127.0.0.1:8003/v1`. Use any OpenAI client, or send a request:

```console
$ curl http://127.0.0.1:8003/v1/chat/completions -d '{
    "messages": [{"role": "user", "content": "Write one sentence about the sea."}]
  }'
```

**System 1** answers your questions about a text:

```console
$ curl http://127.0.0.1:8001/v1/systemone -d '{
    "state": "I paid two times for one order. Please help me today.",
    "questions": {
      "angry": {"type": "noul", "instructions": "Is the customer angry?"},
      "urgent": {"type": "score", "instructions": "How urgent is it?",
                 "criteria": ["not urgent", "soon", "now"]},
      "team": {"type": "choice", "instructions": "Which team must help?",
               "criteria": {"payments": "Money or an invoice", "delivery": "A parcel"}}
    }
  }'
```

The answer depends on the type of the question:

- `noul` gives the probability of "yes", from 0 to 1.
- `score` gives a number on your scale, from 0 (`not urgent`) to 2 (`now`).
- `choice` gives one of your names, `payments` or `delivery`.

> [!WARNING]
> The models have no login. They listen only on your Mac, but other computers can use them if you change `host` in the
> settings or forward a port. Some System 1 models, such as Clef, run their own Python program, so use only models from
> people that you trust.

## Settings

All settings are in `~/.config/mlx-console/config.toml`: the models, the addresses, the keys, the colors, and more.
The [default file](assets/config.toml) explains each one. The app applies a change when you save the file.

## Develop

```console
$ cargo test          # Run all tests with small test models
$ docs/pictures.sh    # Take the pictures on this page again
```

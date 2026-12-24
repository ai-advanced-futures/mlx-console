//! A text that comes token by token: what the model program writes, and what the client gets.

use axum::body::Bytes;
use serde_json::{Value, json};

/// The name that `mlx_lm.server` gives to the model that it started with.
pub const BUILT_IN_NAME: &str = "default_model";

/// The form of the answer that the client wants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    /// The program of a user writes the answer. It can have another form of stream, so the client gets
    /// each byte at once.
    AsItIs,
    /// The events of `mlx_lm.server`, with or without the one that has only the exact numbers.
    Events {
        usage: bool,
    },
    OnePiece,
}

/// What a stream tells about its call.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The model read this share of the prompt.
    Read(f32),
    /// The model wrote one token.
    Token,
    /// The exact numbers at the end.
    Usage(Value),
    Done,
}

/// The way of an answer from the model program to the client.
pub struct Stream {
    events: Events,
    /// The name that the client uses for the model.
    name: String,
    form: Form,
    parts: Parts,
}

impl Stream {
    pub fn new(name: String, form: Form) -> Stream {
        Stream { events: Events::default(), name, form, parts: Parts::default() }
    }

    /// Takes the next bytes of the program, and gives the ones for the client. `tell` gets the news in them.
    pub fn take(&mut self, bytes: Bytes, mut tell: impl FnMut(News)) -> Bytes {
        let mut out = Vec::new();
        for event in self.events.split(&bytes) {
            if let Some(share) = event.progress() {
                tell(News::Read(share));
            }
            if event.is_token() {
                tell(News::Token);
            }
            let has_numbers = event.data["usage"].is_object();
            if has_numbers {
                tell(News::Usage(event.data["usage"].clone()));
            }
            if event.is_done() {
                // Some clients close the connection now, and that is correct.
                tell(News::Done);
            }
            match self.form {
                Form::AsItIs => {}
                Form::OnePiece => self.parts.add(&event.data),
                Form::Events { usage: false } if has_numbers && event.data["choices"] == json!([]) => {}
                Form::Events { .. } => out.extend(replace(&event.raw, &self.name)),
            }
        }
        if self.form == Form::AsItIs { bytes } else { out.into() }
    }

    /// True if the program can stop now. A complete answer of the built-in program ends with `[DONE]`.
    pub fn is_complete(&self) -> bool {
        self.form == Form::AsItIs || self.events.done
    }

    /// The answer in one piece.
    pub fn join(self) -> Value {
        self.parts.join(&self.name)
    }
}

/// Puts the parts of a stream together to the answer that `mlx_lm.server` gives without a stream.
#[derive(Default)]
struct Parts {
    /// The first part has the fields that stay the same.
    first: Value,
    text: String,
    reasoning: String,
    tools: Vec<Value>,
    finish: Value,
    usage: Value,
}

impl Parts {
    fn add(&mut self, part: &Value) {
        if self.first.is_null() {
            self.first = part.clone();
        }
        if part["usage"].is_object() {
            self.usage = part["usage"].clone();
        }
        let choice = &part["choices"][0];
        let delta = &choice["delta"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        self.text += &(text(&choice["text"]) + &text(&delta["content"]));
        self.reasoning += &text(&delta["reasoning"]);
        self.tools.extend(delta["tool_calls"].as_array().into_iter().flatten().cloned());
        if !choice["finish_reason"].is_null() {
            self.finish = choice["finish_reason"].clone();
        }
    }

    fn join(self, name: &str) -> Value {
        let mut answer = self.first;
        answer["model"] = name.into();
        let mut choice = json!({"index": 0, "finish_reason": self.finish});
        if answer["object"] == "chat.completion.chunk" {
            answer["object"] = "chat.completion".into();
            let text = Some(self.text).filter(|text| !text.is_empty());
            let mut message = json!({"role": "assistant", "content": text});
            if !self.reasoning.is_empty() {
                message["reasoning"] = self.reasoning.into();
            }
            let mut tools = self.tools;
            // The place in the list is a field of a stream only.
            tools.iter_mut().filter_map(Value::as_object_mut).for_each(|tool| drop(tool.remove("index")));
            if !tools.is_empty() {
                message["tool_calls"] = tools.into();
            }
            choice["message"] = message;
        } else {
            choice["text"] = self.text.into();
        }
        answer["choices"] = json!([choice]);
        answer["usage"] = self.usage;
        answer
    }
}

/// Cuts a stream of bytes into server-sent events.
#[derive(Default)]
pub struct Events {
    rest: Vec<u8>,
    done: bool,
}

pub struct Event {
    raw: Vec<u8>,
    data: Value,
}

impl Events {
    pub fn split(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.rest.extend(bytes);
        let mut events = Vec::new();
        while let Some(end) = end_of_event(&self.rest) {
            let raw: Vec<u8> = self.rest.drain(..end).collect();
            let data = data(&raw).and_then(|data| serde_json::from_slice(data).ok());
            let event = Event { raw, data: data.unwrap_or_default() };
            self.done |= event.is_done();
            events.push(event);
        }
        events
    }
}

/// The place after the first empty line. A line can end with `\n` or with `\r\n`.
fn end_of_event(bytes: &[u8]) -> Option<usize> {
    let mut ends = bytes.iter().enumerate().filter(|(_, byte)| **byte == b'\n').map(|(at, _)| at);
    let mut last = ends.next()?;
    ends.find_map(|at| {
        let is_empty = matches!(&bytes[last + 1..at], b"" | b"\r");
        last = at;
        is_empty.then_some(at + 1)
    })
}

/// The data of an event, without the name of the field.
fn data(event: &[u8]) -> Option<&[u8]> {
    event.split(|byte| *byte == b'\n').find_map(|line| line.strip_prefix(b"data:")).map(<[u8]>::trim_ascii)
}

impl Event {
    /// True if this event has text. `mlx_lm.server` sends one event for each token.
    pub fn is_token(&self) -> bool {
        self.data["choices"].as_array().into_iter().flatten().any(|choice| {
            let delta = &choice["delta"];
            [&choice["text"], &delta["content"], &delta["reasoning"], &delta["reasoning_content"], &delta["tool_calls"]]
                .iter()
                .any(|part| {
                    part.as_str().is_some_and(|text| !text.is_empty())
                        || part.as_array().is_some_and(|list| !list.is_empty())
                })
        })
    }

    fn is_done(&self) -> bool {
        data(&self.raw) == Some(b"[DONE]")
    }

    /// How much of the prompt the model read, from `: keepalive 512/4096`.
    fn progress(&self) -> Option<f32> {
        let text = std::str::from_utf8(self.raw.strip_prefix(b": keepalive ")?).ok()?;
        let (done, total) = text.trim().split_once('/')?;
        Some(done.parse::<f32>().ok()? / total.parse::<f32>().ok()?.max(1.0))
    }
}

/// Puts the name that the client used in place of the built-in name.
pub fn replace(body: &[u8], name: &str) -> Vec<u8> {
    let field = |name: &str| format!("\"model\": {}", Value::from(name));
    let old = field(BUILT_IN_NAME);
    match body.windows(old.len()).position(|part| part == old.as_bytes()) {
        Some(at) => [&body[..at], field(name).as_bytes(), &body[at + old.len()..]].concat(),
        None => body.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(more: &str) -> String {
        format!(
            "data: {{\"id\": \"1\", \"object\": \"chat.completion.chunk\", \"model\": \"default_model\", {more}}}\n\n"
        )
    }

    /// A stream as `mlx_lm.server` writes it.
    fn answer() -> String {
        let part = |delta: &str| {
            chunk(&format!("\"choices\": [{{\"index\": 0, \"finish_reason\": null, \"delta\": {delta}}}]"))
        };
        let last = "\"choices\": [{\"index\": 0, \"finish_reason\": \"tool_calls\", \"delta\": {\"content\": \"\"}}]";
        [
            ": keepalive 512/2048\n\n".into(),
            part("{\"role\": \"assistant\", \"reasoning\": \"so\"}"),
            part("{\"content\": \"日本 \\\"model\\\": \\\"default_model\\\"\"}"),
            part("{\"content\": \"\\n\\n🙂\"}"),
            part("{\"tool_calls\": [{\"index\": 0, \"id\": \"a\"}]}"),
            chunk(last),
            chunk("\"choices\": [], \"usage\": {\"prompt_tokens\": 7, \"completion_tokens\": 4}"),
            "data: [DONE]\n\n".into(),
        ]
        .concat()
    }

    /// The bytes for the client, and the news. `cut` gives the size of each next packet.
    fn run(form: Form, answer: &str, mut cut: impl FnMut() -> usize) -> (Stream, String, Vec<News>) {
        let mut stream = Stream::new("mine".into(), form);
        let (mut rest, mut out, mut news) = (answer.as_bytes(), Vec::new(), Vec::new());
        while !rest.is_empty() {
            let (packet, later) = rest.split_at(cut().min(rest.len()));
            out.extend(stream.take(Bytes::copy_from_slice(packet), |new| news.push(new)));
            rest = later;
        }
        (stream, String::from_utf8(out).unwrap(), news)
    }

    #[test]
    fn the_packets_change_nothing() {
        let usage = json!({"prompt_tokens": 7, "completion_tokens": 4});
        let token = News::Token;
        let news =
            [News::Read(0.25), token.clone(), token.clone(), token.clone(), token, News::Usage(usage), News::Done];
        let mut seed = 1_u64;
        for ends in ["\n", "\r\n"] {
            let answer = answer().replace('\n', ends);
            for form in [Form::AsItIs, Form::Events { usage: true }, Form::Events { usage: false }, Form::OnePiece] {
                let whole = run(form, &answer, || usize::MAX);
                assert_eq!(whole.2, news, "{form:?}");
                for size in (1..200).step_by(9) {
                    let part = run(form, &answer, || {
                        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        1 + (seed >> 33) as usize % size
                    });
                    assert_eq!((&part.1, &part.2), (&whole.1, &whole.2), "{form:?} {size}");
                    assert!(part.0.is_complete() && part.0.join() == run(form, &answer, || usize::MAX).0.join());
                }
            }
        }
        let (stream, ..) = run(Form::Events { usage: true }, &answer().replace("data: [DONE]\n\n", ""), || 100);
        assert!(!stream.is_complete(), "an answer without its end is not complete");
    }

    #[test]
    fn each_client_gets_the_form_that_it_asked_for() {
        let answer = answer();
        let mine = answer.replace("\"model\": \"default_model\"", "\"model\": \"mine\"");
        let out = |form| run(form, &answer, || 90);
        assert_eq!(out(Form::AsItIs).1, answer);
        assert_eq!(out(Form::Events { usage: true }).1, mine);
        let events = mine.split_inclusive("\n\n").filter(|event| !event.contains("usage"));
        assert_eq!(out(Form::Events { usage: false }).1, events.collect::<String>());
        let (stream, text, _) = out(Form::OnePiece);
        let message = json!({
            "role": "assistant", "content": "日本 \"model\": \"default_model\"\n\n🙂", "reasoning": "so",
            "tool_calls": [{"id": "a"}],
        });
        let usage = json!({"prompt_tokens": 7, "completion_tokens": 4});
        let whole = json!({"id": "1", "object": "chat.completion", "model": "mine", "usage": usage,
            "choices": [{"index": 0, "finish_reason": "tool_calls", "message": message}]});
        assert_eq!((text.as_str(), stream.join()), ("", whole));
    }

    #[test]
    fn a_text_without_a_chat_stays_a_text() {
        let part = |text: &str| {
            format!(
                "data: {{\"object\": \"text_completion\", \"choices\": [{{\"text\": {text:?}, \"finish_reason\": \"length\"}}]}}\n\n"
            )
        };
        let (stream, ..) = run(Form::OnePiece, &(part("a") + &part("b") + "data: [DONE]\n\n"), || 7);
        let choice = json!({"index": 0, "finish_reason": "length", "text": "ab"});
        let whole = json!({"object": "text_completion", "choices": [choice], "model": "mine", "usage": null});
        assert_eq!(stream.join(), whole);
    }

    #[test]
    fn a_stream_is_cut_at_the_events_and_not_at_the_packets() {
        let mut events = Events::default();
        assert_eq!(events.split(b"data: {\"choices\": [{\"delta\": {\"content\": \"h").len(), 0);
        let found = events.split(b"i\"}}]}\n\n: keepalive 512/2048\n\ndata: [DO");
        assert_eq!(found.len(), 2);
        assert!(found[0].is_token() && !found[1].is_token());
        assert_eq!(found[1].progress(), Some(0.25));
        assert!(!events.done);
        assert!(events.split(b"NE]\n\n")[0].is_done() && events.done);
    }

    #[test]
    fn text_in_each_form_is_a_token() {
        let token = |json: &str| Events::default().split(format!("data: {json}\n\n").as_bytes())[0].is_token();
        assert!(token(r#"{"choices": [{"text": "a"}]}"#));
        assert!(token(r#"{"choices": [{"delta": {"role": "assistant", "reasoning": "a"}}]}"#));
        assert!(token(r#"{"choices": [{"delta": {"tool_calls": [{"id": 1}]}}]}"#));
        assert!(!token(r#"{"choices": [{"delta": {"content": ""}, "finish_reason": "stop"}]}"#));
        assert!(!token(r#"{"choices": [], "usage": {"prompt_tokens": 1}}"#));
    }

    #[test]
    fn the_model_name_changes_only_in_its_own_field() {
        let body = br#"{"id": 1, "model": "default_model", "text": "\"model\": \"default_model\""}"#;
        let new = String::from_utf8(replace(body, "mine")).unwrap();
        assert_eq!(new, r#"{"id": 1, "model": "mine", "text": "\"model\": \"default_model\""}"#);
    }
}

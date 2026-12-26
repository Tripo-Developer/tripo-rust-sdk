//! Chat with language models through `POST /v3/openai/chat/completions`, which
//! follows the OpenAI Chat Completions protocol.
//!
//! ```no_run
//! use tripo3d_sdk::{ChatCompletionParams, ChatMessage, ClientOptions, TripoClient};
//!
//! # async fn run() -> tripo3d_sdk::Result<()> {
//! let client = TripoClient::new(ClientOptions::default())?;
//! let params = ChatCompletionParams {
//!     max_completion_tokens: Some(256),
//!     ..ChatCompletionParams::new("gpt-4.1-mini", vec![ChatMessage::user("What is a UV map?")])
//! };
//! let reply = client
//!     .stream_chat_completion(params, |chunk| print!("{}", chunk.text()))
//!     .await?;
//! println!("{:?}", reply.usage);
//! # Ok(())
//! # }
//! ```

use crate::client::TripoClient;
use crate::error::{Error, Result};
use crate::http::{header, parse_chat_error, RequestOptions};
use crate::models::null_as_default;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// The server ends a plain chat request after 60 seconds and a streamed one
/// after 300. A shorter client timeout is raised past that, so that the
/// server's own answer arrives.
const CHAT_TIMEOUT: Duration = Duration::from_secs(90);
const CHAT_STREAM_TIMEOUT: Duration = Duration::from_secs(330);

const COMPLETIONS_PATH: &str = "/openai/chat/completions";
const TASK_ID_HEADER: &str = "x-tripo-task-id";

/// One message of a conversation. To continue a conversation, append the
/// assistant's message from the response as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// `"system"`, `"user"`, `"assistant"` or `"tool"`.
    pub role: String,
    /// `None` only in an assistant message that calls tools.
    #[serde(default)]
    pub content: Option<ChatContent>,
    /// The reasoning some models return next to the reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tool_calls: Vec<ChatToolCall>,
    /// The ID of the call that a `"tool"` message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    fn new(role: &str, content: impl Into<ChatContent>) -> Self {
        Self {
            role: role.into(),
            content: Some(content.into()),
            ..Default::default()
        }
    }

    pub fn system(content: impl Into<ChatContent>) -> Self {
        Self::new("system", content)
    }

    /// `content` is text, or a `Vec<ChatContentPart>` with images or files.
    pub fn user(content: impl Into<ChatContent>) -> Self {
        Self::new("user", content)
    }

    pub fn assistant(content: impl Into<ChatContent>) -> Self {
        Self::new("assistant", content)
    }

    /// The result of the tool call `tool_call_id`.
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<ChatContent>) -> Self {
        Self {
            tool_call_id: Some(tool_call_id.into()),
            ..Self::new("tool", content)
        }
    }
}

/// The content of a [`ChatMessage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChatContent {
    Text(String),
    Parts(Vec<ChatContentPart>),
}

impl From<&str> for ChatContent {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<String> for ChatContent {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<Vec<ChatContentPart>> for ChatContent {
    fn from(parts: Vec<ChatContentPart>) -> Self {
        Self::Parts(parts)
    }
}

/// A piece of a message. Only user messages may carry images and files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatContentPart {
    Text { text: String },
    ImageUrl { image_url: ChatImageUrl },
    File { file: ChatFile },
}

impl ChatContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// `url` is a public URL that the model provider can download, or a
    /// `data:image/...;base64,` URI. A file_token does not work here.
    pub fn image(url: impl Into<String>) -> Self {
        Self::ImageUrl {
            image_url: ChatImageUrl {
                url: url.into(),
                detail: None,
            },
        }
    }

    /// `data_uri` has the form `data:application/pdf;base64,...`. Not every
    /// model reads files.
    pub fn file(filename: impl Into<String>, data_uri: impl Into<String>) -> Self {
        Self::File {
            file: ChatFile {
                file_data: data_uri.into(),
                filename: Some(filename.into()),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatImageUrl {
    pub url: String,
    /// `"auto"`, `"low"` or `"high"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatFile {
    pub file_data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// A function the model may call. Build with [`ChatTool::function`].
#[derive(Debug, Clone, Serialize)]
pub struct ChatTool {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub function: ChatFunction,
}

impl ChatTool {
    /// `parameters` is a JSON Schema.
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> Self {
        Self {
            tool_type: "function".into(),
            function: ChatFunction {
                name: name.into(),
                description: description.into(),
                parameters,
            },
        }
    }
}

/// The function of a [`ChatTool`].
#[derive(Debug, Clone, Serialize)]
pub struct ChatFunction {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// A function call requested by the model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ChatFunctionCall,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatFunctionCall {
    pub name: String,
    /// JSON text written by the model; it may be invalid.
    pub arguments: String,
}

/// Parameters for [`TripoClient::create_chat_completion`]. Build with
/// [`ChatCompletionParams::new`]. The server rejects fields it does not know,
/// including `metadata` and `external_task_id`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatCompletionParams {
    /// An ID from [`TripoClient::list_chat_models`].
    pub model: String,
    pub messages: Vec<ChatMessage>,
    /// Limits the output, reasoning included. The server defaults to 4096 and
    /// reserves the credits for all of it up front.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,
    /// Such as `"low"`, `"medium"` or `"high"`; only affects reasoning models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ChatTool>,
    /// `"auto"`, `"none"`, `"required"` or an object naming a function.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    /// Requests JSON output, for example `json!({ "type": "json_object" })`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub logit_bias: HashMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl ChatCompletionParams {
    pub fn new(model: impl Into<String>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            ..Default::default()
        }
    }
}

/// A model's reply.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatCompletion {
    /// Assigned by the model provider.
    pub id: String,
    /// The Tripo3D task, which `get_task` and the usage records know.
    #[serde(skip)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub created: i64,
    pub model: String,
    /// Always one choice.
    pub choices: Vec<ChatChoice>,
    #[serde(default)]
    pub usage: Option<ChatUsage>,
}

impl ChatCompletion {
    /// The text of the reply, or `""` if there is none.
    pub fn text(&self) -> &str {
        match self.choices.first().map(|c| &c.message.content) {
            Some(Some(ChatContent::Text(text))) => text,
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatChoice {
    pub message: ChatMessage,
    /// `"stop"`, `"length"`, `"tool_calls"` or `"content_filter"`. With
    /// `"length"` the reply may be empty, as reasoning tokens count too.
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// The tokens that are billed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ChatUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub prompt_tokens_details: ChatPromptTokensDetails,
    #[serde(default, deserialize_with = "null_as_default")]
    pub completion_tokens_details: ChatCompletionTokensDetails,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ChatPromptTokensDetails {
    #[serde(default, deserialize_with = "null_as_default")]
    pub cached_tokens: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub cache_write_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ChatCompletionTokensDetails {
    #[serde(default, deserialize_with = "null_as_default")]
    pub reasoning_tokens: u64,
}

/// One event of a streamed reply.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatChunk {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub model: String,
    /// Empty in the last chunk, which carries `usage`.
    #[serde(default)]
    pub choices: Vec<ChatChunkChoice>,
    #[serde(default)]
    pub usage: Option<ChatUsage>,
}

impl ChatChunk {
    /// The text this chunk adds to the reply, which may be `""`.
    pub fn text(&self) -> &str {
        self.choices
            .first()
            .and_then(|c| c.delta.content.as_deref())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatChunkChoice {
    #[serde(default, deserialize_with = "null_as_default")]
    pub delta: ChatDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// What a chunk adds to the message.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatDelta {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub tool_calls: Vec<ChatToolCallDelta>,
}

/// A fragment of the tool call at `index`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatToolCallDelta {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub function: ChatFunctionCallDelta,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatFunctionCallDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// One entry of [`TripoClient::list_chat_models`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChatModel {
    pub id: String,
    #[serde(default)]
    pub created: i64,
    /// The vendor, such as `"openai"` or `"anthropic"`.
    #[serde(default)]
    pub owned_by: String,
}

impl TripoClient {
    /// `GET /v3/openai/models` — the models that
    /// [`TripoClient::create_chat_completion`] accepts.
    pub async fn list_chat_models(&self) -> Result<Vec<ChatModel>> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<ChatModel>,
        }
        let opts = RequestOptions {
            openai: true,
            ..Default::default()
        };
        let response = self
            .http
            .execute(Method::GET, "/openai/models", opts)
            .await?;
        Ok(read_json::<List>(response, false).await?.data)
    }

    /// `POST /v3/openai/chat/completions` — chat with a language model and
    /// get the whole reply at once. The server gives up after 60 seconds; use
    /// [`TripoClient::stream_chat_completion`] for long replies.
    ///
    /// It is billed by tokens. Failures are returned as [`Error::Chat`].
    pub async fn create_chat_completion(
        &self,
        params: ChatCompletionParams,
    ) -> Result<ChatCompletion> {
        let mut body = chat_body("create_chat_completion", &params)?;
        if let Some(fields) = body.as_object_mut() {
            fields.remove("stream");
            fields.remove("stream_options");
        }
        let response = self.post_chat(&body, CHAT_TIMEOUT).await?;
        let task_id = header(&response, TASK_ID_HEADER);
        let completion = read_json(response, true).await?;
        Ok(ChatCompletion {
            task_id,
            ..completion
        })
    }

    /// [`TripoClient::create_chat_completion`] with a streamed reply of up to
    /// 300 seconds. Passes every chunk to `on_chunk` and returns the
    /// assembled reply, including tool calls and usage.
    ///
    /// Dropping the future stops the stream, but what was generated is still
    /// billed.
    pub async fn stream_chat_completion<F>(
        &self,
        params: ChatCompletionParams,
        mut on_chunk: F,
    ) -> Result<ChatCompletion>
    where
        F: FnMut(&ChatChunk),
    {
        let mut body = chat_body("stream_chat_completion", &params)?;
        body["stream"] = true.into();
        body["stream_options"] = serde_json::json!({ "include_usage": true });
        let response = self.post_chat(&body, CHAT_STREAM_TIMEOUT).await?;

        let mut reply = ChatCompletion {
            task_id: header(&response, TASK_ID_HEADER),
            choices: vec![ChatChoice {
                message: ChatMessage {
                    role: "assistant".into(),
                    ..Default::default()
                },
                finish_reason: None,
            }],
            ..Default::default()
        };
        self.http
            .read_events(response, |_, data| {
                if data == "[DONE]" {
                    return Some(Ok(()));
                }
                if let Some(error) = parse_chat_error(data.as_bytes(), 200, None) {
                    return Some(Err(error));
                }
                match serde_json::from_str::<ChatChunk>(data) {
                    Ok(chunk) => {
                        reply.add(&chunk);
                        on_chunk(&chunk);
                        None
                    }
                    Err(e) => Some(Err(e.into())),
                }
            })
            .await?;
        Ok(reply)
    }

    async fn post_chat(&self, body: &Value, timeout: Duration) -> Result<reqwest::Response> {
        let opts = RequestOptions {
            json: Some(body),
            timeout: Some(self.http.timeout().max(timeout)),
            openai: true,
            ..Default::default()
        };
        self.http
            .execute(Method::POST, COMPLETIONS_PATH, opts)
            .await
    }
}

impl ChatCompletion {
    fn add(&mut self, chunk: &ChatChunk) {
        if !chunk.id.is_empty() {
            self.id.clone_from(&chunk.id);
            self.model.clone_from(&chunk.model);
            self.created = chunk.created;
        }
        if chunk.usage.is_some() {
            self.usage.clone_from(&chunk.usage);
        }
        let Some(ChatChunkChoice {
            delta,
            finish_reason,
        }) = chunk.choices.first()
        else {
            return;
        };
        let choice = &mut self.choices[0];
        if finish_reason.is_some() {
            choice.finish_reason.clone_from(finish_reason);
        }
        let message = &mut choice.message;
        if let Some(text) = delta.content.as_deref().filter(|t| !t.is_empty()) {
            match &mut message.content {
                Some(ChatContent::Text(content)) => content.push_str(text),
                content => *content = Some(text.into()),
            }
        }
        if let Some(text) = delta.reasoning_content.as_deref().filter(|t| !t.is_empty()) {
            message
                .reasoning_content
                .get_or_insert_with(String::new)
                .push_str(text);
        }
        for fragment in &delta.tool_calls {
            let calls = &mut message.tool_calls;
            // The index only ever grows by one, so anything else is a new call.
            let index = fragment.index.min(calls.len());
            if index == calls.len() {
                calls.push(ChatToolCall {
                    call_type: "function".into(),
                    ..Default::default()
                });
            }
            let call = &mut calls[index];
            if let Some(id) = fragment.id.as_ref().filter(|id| !id.is_empty()) {
                call.id.clone_from(id);
            }
            if let Some(name) = fragment.function.name.as_ref().filter(|n| !n.is_empty()) {
                call.function.name.clone_from(name);
            }
            call.function
                .arguments
                .push_str(fragment.function.arguments.as_deref().unwrap_or_default());
        }
    }
}

fn chat_body(method: &str, params: &ChatCompletionParams) -> Result<Value> {
    if params.model.trim().is_empty() {
        return Err(Error::invalid_argument(format!(
            "{method}: `model` is required (see list_chat_models)"
        )));
    }
    if params.messages.is_empty() {
        return Err(Error::invalid_argument(format!(
            "{method}: `messages` is required"
        )));
    }
    Ok(serde_json::to_value(params)?)
}

/// Read a successful response that has no envelope.
async fn read_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    billed: bool,
) -> Result<T> {
    let status = Some(response.status().as_u16());
    let bytes = response.bytes().await.map_err(|e| Error::Request {
        message: format!("failed to read response body: {e}"),
        status,
        body: None,
        source: Some(e),
        indeterminate: billed,
    })?;
    serde_json::from_slice(&bytes).map_err(|e| Error::Request {
        message: format!("malformed response: {e}"),
        status,
        body: Some(String::from_utf8_lossy(&bytes).to_string()),
        source: None,
        indeterminate: false,
    })
}

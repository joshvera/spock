//! The protocol loop. `lsp-server` owns framing, the initialize handshake and shutdown
//! detection. This module owns documents and answers. It writes nothing to standard output
//! except through the connection.

use std::{
    collections::{HashMap, HashSet},
    process::ExitCode,
};

use lsp_server::{
    Connection, ErrorCode, Message, Notification, Request, RequestId, Response, ResponseError,
};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentFormattingParams, DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse,
    GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents, HoverParams,
    InitializeResult, InlayHint, InlayHintKind, InlayHintLabel, InlayHintParams, Location,
    MarkupContent, MarkupKind, OneOf, Position, PositionEncodingKind, PublishDiagnosticsParams,
    Range, ServerCapabilities, ServerInfo, SymbolKind, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, TextEdit, Uri,
    notification::{Notification as _, PublishDiagnostics},
    request::{
        DocumentSymbolRequest, Formatting, GotoDefinition, HoverRequest, InlayHintRequest,
        Request as _,
    },
};
use spock_syntax::{Disk, Files, Span};

use crate::{
    analysis::{
        Checked, Definition, DiagnosticSeverity, FileDiagnostic, Symbol, SymbolKind as Kind,
    },
    edits::EditError,
    error::Error,
    facts::TypeFact,
    file_uri::{file_path, file_uri},
    overlay::Overlay,
    positions::{LineIndex, Utf16Pos},
};

struct Doc {
    uri: Uri,
    /// Lexical path the checker and the overlay share.
    key: String,
    version: i32,
    text: String,
}

struct Session {
    docs: HashMap<String, Doc>,
    /// URIs that have been sent diagnostics, so a later check can clear them.
    published: HashSet<String>,
    shutdown: bool,
}

pub fn run() -> Result<ExitCode, Error> {
    let (connection, threads) = Connection::stdio();
    let (id, _params) = connection.initialize_start().map_err(|_| Error::Connection)?;
    let result = InitializeResult {
        capabilities: capabilities(),
        server_info: Some(ServerInfo {
            name: "spock".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    let value = serde_json::to_value(result).map_err(|_| Error::Encode)?;
    connection.initialize_finish(id, value).map_err(|_| Error::Connection)?;
    let mut session = Session { docs: HashMap::new(), published: HashSet::new(), shutdown: false };
    for message in &connection.receiver {
        if let Some(code) = session.on_message(&connection, message)? {
            drop(connection);
            let _ = threads.join();
            return Ok(code);
        }
    }
    let _ = threads.join();
    Ok(ExitCode::SUCCESS)
}

fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(PositionEncodingKind::UTF16),
        text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
            open_close: Some(true),
            change: Some(TextDocumentSyncKind::INCREMENTAL),
            will_save: Some(false),
            will_save_wait_until: Some(false),
            save: None,
        })),
        notebook_document_sync: None,
        selection_range_provider: None,
        hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
        completion_provider: None,
        signature_help_provider: None,
        definition_provider: Some(OneOf::Left(true)),
        type_definition_provider: None,
        implementation_provider: None,
        references_provider: None,
        document_highlight_provider: None,
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: None,
        code_action_provider: None,
        code_lens_provider: None,
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: None,
        document_on_type_formatting_provider: None,
        rename_provider: None,
        document_link_provider: None,
        color_provider: None,
        folding_range_provider: None,
        declaration_provider: None,
        execute_command_provider: None,
        workspace: None,
        call_hierarchy_provider: None,
        semantic_tokens_provider: None,
        moniker_provider: None,
        linked_editing_range_provider: None,
        inline_value_provider: None,
        inlay_hint_provider: Some(OneOf::Left(true)),
        diagnostic_provider: None,
        experimental: None,
    }
}

impl Session {
    fn on_message(
        &mut self,
        connection: &Connection,
        message: Message,
    ) -> Result<Option<ExitCode>, Error> {
        match message {
            Message::Request(request) => self.on_request(connection, request),
            Message::Notification(notification) => self.on_notification(connection, notification),
            Message::Response(_) => Ok(None),
        }
    }

    fn on_request(
        &mut self,
        connection: &Connection,
        request: Request,
    ) -> Result<Option<ExitCode>, Error> {
        // `handle_shutdown` requires the next message to be `exit`. The protocol allows
        // a request in between, which must be rejected, so shutdown is answered here and
        // `exit` is the notification that ends the process.
        if request.method == "shutdown" {
            self.shutdown = true;
            let response =
                Response { id: request.id, response_result: Ok(serde_json::Value::Null) };
            connection.sender.send(Message::Response(response)).map_err(|_| Error::Connection)?;
            return Ok(None);
        }
        let id = request.id.clone();
        if self.shutdown {
            return self.fail(connection, id, ErrorCode::InvalidRequest as i32, "shutdown");
        }
        let response = match request.method.as_str() {
            HoverRequest::METHOD => self.hover(request),
            GotoDefinition::METHOD => self.definition(request),
            DocumentSymbolRequest::METHOD => self.symbols(request),
            Formatting::METHOD => self.format(request),
            InlayHintRequest::METHOD => self.inlays(request),
            _ => Err(error(ErrorCode::MethodNotFound as i32, "method not found")),
        };
        let message = match response {
            Ok(result) => Response { id, response_result: Ok(result) },
            Err(error) => Response { id, response_result: Err(error) },
        };
        connection.sender.send(Message::Response(message)).map_err(|_| Error::Connection)?;
        Ok(None)
    }

    fn on_notification(
        &mut self,
        connection: &Connection,
        notification: Notification,
    ) -> Result<Option<ExitCode>, Error> {
        if notification.method == "exit" {
            let code = if self.shutdown { ExitCode::SUCCESS } else { ExitCode::from(1) };
            return Ok(Some(code));
        }
        if self.shutdown {
            return Ok(None);
        }
        if notification.method == "$/cancelRequest" {
            // This loop finishes a request before it reads the next message, so a cancel is
            // never pending. Remembering the id would reject a later request that reuses it.
            return Ok(None);
        }
        let changed = match notification.method.as_str() {
            "textDocument/didOpen" => self.did_open(notification.params),
            "textDocument/didChange" => self.did_change(notification.params),
            "textDocument/didClose" => self.did_close(connection, notification.params)?,
            _ => false,
        };
        if changed {
            self.publish(connection)?;
        }
        Ok(None)
    }

    fn did_open(&mut self, params: serde_json::Value) -> bool {
        let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(params) else {
            return false;
        };
        let Some(doc) = doc_from(
            &params.text_document.uri,
            params.text_document.version,
            params.text_document.text,
        ) else {
            return false;
        };
        self.docs.insert(doc.uri.to_string(), doc);
        true
    }

    fn did_change(&mut self, params: serde_json::Value) -> bool {
        let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(params) else {
            return false;
        };
        let Some(doc) = self.docs.get_mut(&params.text_document.uri.to_string()) else {
            return false;
        };
        // The version is the buffer after this edit. A version that is not newer cannot
        // roll the text back to a document the client has already left.
        if params.text_document.version <= doc.version {
            return false;
        }
        let Ok(next) = apply_batch(&doc.text, &params.content_changes) else {
            // One bad range rejects the whole notification. Text and version stay as they were.
            return false;
        };
        doc.text = next;
        doc.version = params.text_document.version;
        true
    }

    fn did_close(
        &mut self,
        connection: &Connection,
        params: serde_json::Value,
    ) -> Result<bool, Error> {
        let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(params) else {
            return Ok(false);
        };
        let uri = params.text_document.uri.to_string();
        self.docs.remove(&uri);
        self.publish_one(connection, &params.text_document.uri, None, Vec::new())?;
        self.published.remove(&uri);
        Ok(true)
    }

    fn publish(&mut self, connection: &Connection) -> Result<(), Error> {
        let buffers = self.buffers();
        let mut by_uri: HashMap<String, (Uri, Option<i32>, Vec<lsp_types::Diagnostic>)> =
            HashMap::new();
        for doc in self.docs.values() {
            // A clean file still publishes an empty list, so the editor can clear a previous error.
            by_uri.insert(doc.uri.to_string(), (doc.uri.clone(), Some(doc.version), Vec::new()));
        }
        for doc in self.docs.values() {
            let checked = Checked::new(&doc.key, &doc.text, &buffers);
            for diagnostic in checked.diagnostics() {
                let Some(uri) = uri_for(&diagnostic.path, &self.docs) else { continue };
                let source = text_of(&diagnostic.path, &buffers);
                let key = uri.to_string();
                let entry = by_uri
                    .entry(key)
                    .or_insert_with(|| (uri, version_of(&self.docs, &diagnostic.path), Vec::new()));
                entry.2.push(lsp_diagnostic(&source, &diagnostic));
            }
        }
        let mut seen = HashSet::new();
        for (key, (uri, version, diagnostics)) in by_uri {
            self.publish_one(connection, &uri, version, diagnostics)?;
            seen.insert(key);
        }
        let stale: Vec<String> = self.published.difference(&seen).cloned().collect();
        for key in stale {
            if let Ok(uri) = key.parse::<Uri>() {
                self.publish_one(connection, &uri, None, Vec::new())?;
            }
            self.published.remove(&key);
        }
        Ok(())
    }

    fn publish_one(
        &mut self,
        connection: &Connection,
        uri: &Uri,
        version: Option<i32>,
        diagnostics: Vec<lsp_types::Diagnostic>,
    ) -> Result<(), Error> {
        let params = PublishDiagnosticsParams { uri: uri.clone(), diagnostics, version };
        let notification = Notification {
            method: PublishDiagnostics::METHOD.to_owned(),
            params: serde_json::to_value(params).map_err(|_| Error::Encode)?,
        };
        connection
            .sender
            .send(Message::Notification(notification))
            .map_err(|_| Error::Connection)?;
        self.published.insert(uri.to_string());
        Ok(())
    }

    fn hover(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let params: HoverParams = parse(request.params)?;
        let Some(doc) = self.doc(&params.text_document_position_params.text_document) else {
            return Ok(serde_json::Value::Null);
        };
        let checked = Checked::new(&doc.key, &doc.text, &self.buffers());
        let offset = offset_of(&doc.text, params.text_document_position_params.position);
        let Some(hover) = checked.hover_at(offset) else {
            return Ok(serde_json::Value::Null);
        };
        let value = Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: hover.markdown,
            }),
            range: Some(range_of(&doc.text, hover.span)),
        };
        serde_json::to_value(value)
            .map_err(|_| error(ErrorCode::InternalError as i32, "could not encode hover"))
    }

    fn definition(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let params: GotoDefinitionParams = parse(request.params)?;
        let Some(doc) = self.doc(&params.text_document_position_params.text_document) else {
            return Ok(serde_json::Value::Null);
        };
        let buffers = self.buffers();
        let checked = Checked::new(&doc.key, &doc.text, &buffers);
        let offset = offset_of(&doc.text, params.text_document_position_params.position);
        let defs = checked.definitions_at(offset);
        let locations = locations(&defs, &buffers);
        let value = match locations.as_slice() {
            [] => serde_json::Value::Null,
            [one] => {
                serde_json::to_value(GotoDefinitionResponse::Scalar(one.clone())).map_err(|_| {
                    error(ErrorCode::InternalError as i32, "could not encode definition")
                })?
            }
            many => serde_json::to_value(GotoDefinitionResponse::Array(many.to_vec())).map_err(
                |_| error(ErrorCode::InternalError as i32, "could not encode definition"),
            )?,
        };
        Ok(value)
    }

    fn symbols(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let params: DocumentSymbolParams = parse(request.params)?;
        let Some(doc) = self.doc(&params.text_document) else {
            return Ok(serde_json::Value::Null);
        };
        let checked = Checked::new(&doc.key, &doc.text, &self.buffers());
        let symbols = checked
            .symbols()
            .into_iter()
            .filter_map(|symbol| lsp_symbol(&doc.text, symbol))
            .collect();
        let value = DocumentSymbolResponse::Nested(symbols);
        serde_json::to_value(value)
            .map_err(|_| error(ErrorCode::InternalError as i32, "could not encode symbols"))
    }

    fn format(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let params: DocumentFormattingParams = parse(request.params)?;
        let Some(doc) = self.doc(&params.text_document) else {
            return Err(error(ErrorCode::InvalidParams as i32, "document is not open"));
        };
        match Checked::new(&doc.key, &doc.text, &self.buffers()).format() {
            Ok(None) => serde_json::to_value(Vec::<TextEdit>::new())
                .map_err(|_| error(ErrorCode::InternalError as i32, "could not encode formatting")),
            Ok(Some(formatted)) => {
                let edit = TextEdit { range: full_range(&doc.text), new_text: formatted };
                serde_json::to_value(vec![edit]).map_err(|_| {
                    error(ErrorCode::InternalError as i32, "could not encode formatting")
                })
            }
            Err(message) => Err(error(ErrorCode::RequestFailed as i32, &message)),
        }
    }

    fn inlays(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let params: InlayHintParams = parse(request.params)?;
        let Some(doc) = self.doc(&params.text_document) else {
            return Ok(serde_json::Value::Null);
        };
        let checked = Checked::new(&doc.key, &doc.text, &self.buffers());
        let hints = checked
            .inlays()
            .into_iter()
            .filter(|fact| in_range(&doc.text, fact, &params.range))
            .map(|fact| inlay(&doc.text, fact))
            .collect::<Vec<_>>();
        serde_json::to_value(hints)
            .map_err(|_| error(ErrorCode::InternalError as i32, "could not encode inlays"))
    }

    fn fail(
        &self,
        connection: &Connection,
        id: RequestId,
        code: i32,
        message: &str,
    ) -> Result<Option<ExitCode>, Error> {
        let response = Response { id, response_result: Err(error(code, message)) };
        connection.sender.send(Message::Response(response)).map_err(|_| Error::Connection)?;
        Ok(None)
    }

    fn doc(&self, id: &TextDocumentIdentifier) -> Option<&Doc> {
        self.docs.get(&id.uri.to_string())
    }

    fn buffers(&self) -> HashMap<String, String> {
        self.docs.values().map(|doc| (doc.key.clone(), doc.text.clone())).collect()
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, ResponseError> {
    serde_json::from_value(value)
        .map_err(|_| error(ErrorCode::InvalidParams as i32, "invalid parameters"))
}

fn error(code: i32, message: &str) -> ResponseError {
    ResponseError { code, message: message.to_owned(), data: None }
}

fn doc_from(uri: &Uri, version: i32, text: String) -> Option<Doc> {
    let path = file_path(uri)?;
    Some(Doc { uri: uri.clone(), key: Overlay::key(&path), version, text })
}

fn apply_batch(
    text: &str,
    changes: &[TextDocumentContentChangeEvent],
) -> Result<String, EditError> {
    let edits = changes.iter().map(|change| {
        let (start, end) = match change.range {
            Some(range) => (Some(utf16(range.start)), Some(utf16(range.end))),
            None => (None, None),
        };
        (start, end, change.text.as_str())
    });
    crate::edits::apply_all(text, edits)
}

fn utf16(position: Position) -> Utf16Pos {
    Utf16Pos { line: position.line, character: position.character }
}

fn position_of(at: Utf16Pos) -> Position {
    Position { line: at.line, character: at.character }
}

fn offset_of(source: &str, position: Position) -> u32 {
    LineIndex::new(source).offset(source, utf16(position))
}

fn range_of(source: &str, span: Span) -> Range {
    let index = LineIndex::new(source);
    Range {
        start: position_of(index.position(source, span.lo)),
        end: position_of(index.position(source, span.hi)),
    }
}

fn full_range(source: &str) -> Range {
    let index = LineIndex::new(source);
    let end = index.position(source, source.len() as u32);
    Range { start: Position { line: 0, character: 0 }, end: position_of(end) }
}

fn lsp_diagnostic(source: &str, diagnostic: &FileDiagnostic) -> lsp_types::Diagnostic {
    let severity = match diagnostic.severity {
        DiagnosticSeverity::Error => lsp_types::DiagnosticSeverity::ERROR,
        DiagnosticSeverity::Warning => lsp_types::DiagnosticSeverity::WARNING,
        DiagnosticSeverity::Note => lsp_types::DiagnosticSeverity::INFORMATION,
    };
    let tool_source = if diagnostic.code.is_some() { "spock-lint" } else { "spock" };
    lsp_types::Diagnostic {
        range: range_of(source, diagnostic.span),
        severity: Some(severity),
        code: diagnostic.code.clone().map(lsp_types::NumberOrString::String),
        source: Some(tool_source.to_owned()),
        message: diagnostic.message.clone(),
        related_information: related(source, diagnostic),
        ..lsp_types::Diagnostic::default()
    }
}

fn related(
    source: &str,
    diagnostic: &FileDiagnostic,
) -> Option<Vec<lsp_types::DiagnosticRelatedInformation>> {
    if diagnostic.notes.is_empty() {
        return None;
    }
    let uri = file_uri(&diagnostic.path)?;
    Some(
        diagnostic
            .notes
            .iter()
            .map(|(span, message)| lsp_types::DiagnosticRelatedInformation {
                location: Location { uri: uri.clone(), range: range_of(source, *span) },
                message: message.clone(),
            })
            .collect(),
    )
}

fn uri_for(path: &str, docs: &HashMap<String, Doc>) -> Option<Uri> {
    docs.values()
        .find(|doc| doc.key == Overlay::key(path) || doc.key == path)
        .map(|doc| doc.uri.clone())
        .or_else(|| file_uri(path))
}

fn version_of(docs: &HashMap<String, Doc>, path: &str) -> Option<i32> {
    let key = Overlay::key(path);
    docs.values().find(|doc| doc.key == key).map(|doc| doc.version)
}

fn text_of(path: &str, buffers: &HashMap<String, String>) -> String {
    let key = Overlay::key(path);
    buffers.get(&key).cloned().or_else(|| Disk.read(path).ok()).unwrap_or_default()
}

fn locations(defs: &[Definition], buffers: &HashMap<String, String>) -> Vec<Location> {
    defs.iter()
        .filter_map(|def| {
            let uri = file_uri(&def.path)?;
            let source = text_of(&def.path, buffers);
            Some(Location { uri, range: range_of(&source, def.span) })
        })
        .collect()
}

fn lsp_symbol(source: &str, symbol: Symbol) -> Option<DocumentSymbol> {
    #[allow(deprecated)]
    Some(DocumentSymbol {
        name: symbol.name,
        detail: symbol.detail,
        kind: match symbol.kind {
            Kind::Module => SymbolKind::MODULE,
            Kind::Namespace => SymbolKind::NAMESPACE,
            Kind::Function => SymbolKind::FUNCTION,
            Kind::Struct => SymbolKind::STRUCT,
            Kind::Enum => SymbolKind::ENUM,
            Kind::EnumMember => SymbolKind::ENUM_MEMBER,
            Kind::Field => SymbolKind::FIELD,
            Kind::Constant => SymbolKind::CONSTANT,
            Kind::Type => SymbolKind::TYPE_PARAMETER,
        },
        tags: None,
        deprecated: None,
        range: range_of(source, symbol.span),
        selection_range: range_of(source, symbol.selection),
        children: Some(
            symbol.children.into_iter().filter_map(|child| lsp_symbol(source, child)).collect(),
        ),
    })
}

fn inlay(source: &str, fact: TypeFact) -> InlayHint {
    let index = LineIndex::new(source);
    InlayHint {
        position: position_of(index.position(source, fact.name.hi)),
        label: InlayHintLabel::String(format!(": {}", fact.ty)),
        kind: Some(InlayHintKind::TYPE),
        text_edits: None,
        tooltip: None,
        padding_left: Some(false),
        padding_right: Some(false),
        data: None,
    }
}

fn in_range(source: &str, fact: &TypeFact, range: &Range) -> bool {
    let index = LineIndex::new(source);
    let at = index.position(source, fact.name.lo);
    let start = utf16(range.start);
    let end = utf16(range.end);
    (at.line, at.character) >= (start.line, start.character)
        && (at.line, at.character) <= (end.line, end.character)
}

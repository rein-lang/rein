//! Recursive descent parser: tokens to a `Function` syntax tree.

use crate::ast::{
    Arg, Awaited, Call, Callee, Case, DocBlock, Expr, Function, Import, Input, InputType, Param, Piece, ReturnValue, Spanned,
    Stmt, Struct, StructParam, StructRef, TemplateLit, Value,
};
use crate::diagnostic::{Diagnostic, Span};
use crate::formats::Format;
use crate::doc::parse_doc;
use crate::imports;
use std::collections::HashSet;
use crate::lexer::{lex, Tok};
use crate::schema_types::FormatType;

/// Parses one function file. Stops at the first error and returns the
/// tree built so far, plus that one error.
pub fn parse(src: &str) -> (Function, Vec<Diagnostic>) {
    let mut f = Function::default();
    let toks = match lex(src) {
        Ok(toks) => toks,
        Err(d) => return (f, vec![d]),
    };
    let local_types = interface_names(&toks);
    let mut p = Parser { toks, pos: 0, imports: Vec::new(), items: false, local_types };
    let diags = match p.file(&mut f) {
        Ok(()) => vec![],
        Err(d) => vec![d],
    };
    f.imports = p.imports;
    (f, diags)
}

struct Parser {
    toks: Vec<(Tok, Span)>,
    pos: usize,
    /// The `import` lines so far. A use of a local name reads its path, see [`imports::reference`].
    imports: Vec<Import>,
    /// True once the file has a doc block, an interface or an export. An `import` after that is an error.
    items: bool,
    /// The names of the file's `interface`s, found before parsing, so a use can come before its declaration.
    local_types: HashSet<String>,
}

/// The names that follow an `interface` keyword anywhere in the file.
fn interface_names(toks: &[(Tok, Span)]) -> HashSet<String> {
    toks.windows(2)
        .filter_map(|w| match (&w[0].0, &w[1].0) {
            (Tok::Ident(kw), Tok::Ident(name)) if kw == "interface" => Some(name.clone()),
            _ => None,
        })
        .collect()
}

const IMPORTS_FIRST: &str = "imports come first; move this `import` above the doc comment and the declarations";

const DOC_PLACES: &str =
    "the doc comment must go right before `export default function`, an `interface`, a parameter, a field, or a const answer";
const NO_VARIABLES: &str = "Rein has no variables, except `/** question */ const x: type = await request(...)`";
const ONLY_AWAIT: &str = "only `request` or an imported program can be awaited";
const AWAIT_NEEDS_CONST: &str =
    "`await` gives an answer; import the program, then write `/** question */ const name: Type = await program(...);`, then read `name`";
const ONE_TIMEOUT: &str = "a function has one `@timeout`";
const TIMEOUT_ON_FUNCTION: &str = "`@timeout` goes right above `export default function`, and only there";
const REQUEST_OPTIONS: &str = "`request` takes one option, `timeout`, such as `{ timeout: \"3m\" }`";
const FALLBACK: &str = "a fallback after `??` is `true`, `false`, a tag such as `\"skipped\"`, fixed text in backticks, or a struct such as `{ done: false }`";
const FALLBACK_NAMES: &str = "a fallback takes fixed text only: `${...}` names are not allowed in it yet";
const NO_ELSE: &str ="Rein has no `else`: end the `if` block with a return, and handle the other case after it";

fn no_default(span: Span) -> Diagnostic {
    Diagnostic::error(span, "Rein has no `default`; add a `case` for every member")
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }

    fn span(&self) -> Span {
        self.toks[self.pos].1
    }

    /// Span of the last token consumed.
    fn last_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].1
    }

    /// Consumes the current token. The final `Eof` is never consumed.
    fn bump(&mut self) -> Span {
        let span = self.span();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        span
    }

    fn unexpected(&self, expected: &str) -> Diagnostic {
        if matches!(self.peek(), Tok::Doc(_)) {
            return Diagnostic::error(self.span(), DOC_PLACES);
        }
        Diagnostic::error(
            self.span(),
            format!("expected {expected}, found {}", self.peek().describe()),
        )
    }

    fn expect(&mut self, want: Tok, expected: &str) -> Result<Span, Diagnostic> {
        if *self.peek() == want {
            Ok(self.bump())
        } else {
            Err(self.unexpected(expected))
        }
    }

    /// A tag: a quoted string in a type, a `case` label, or a comparison. A template there is an error that shows
    /// the quoted form.
    fn string(&mut self, expected: &str) -> Result<Spanned<String>, Diagnostic> {
        match self.peek().clone() {
            Tok::Str(value) => {
                let span = self.bump();
                Ok(Spanned { value, span })
            }
            Tok::Template(pieces) => {
                let text = match pieces.as_slice() {
                    [] => "",
                    [Piece::Text(t)] if !t.contains('\n') => t.as_str(),
                    _ => "...",
                };
                Err(Diagnostic::error(self.span(), format!("a tag uses quotes: write \"{text}\" instead of `{text}`")))
            }
            _ => Err(self.unexpected(expected)),
        }
    }

    /// A name of one word. A declaration cannot name a field, so `a.b` is an error here.
    fn ident(&mut self, expected: &str) -> Result<Spanned<String>, Diagnostic> {
        if matches!(self.peek(), Tok::Ident(v) if v.contains('.')) {
            return Err(Diagnostic::error(self.span(), "a name is one word; a `.` reads a field of a struct answer"));
        }
        self.path(expected)
    }

    /// A name, or a field of a struct answer such as `pick.pr`.
    fn path(&mut self, expected: &str) -> Result<Spanned<String>, Diagnostic> {
        if let Tok::Ident(value) = self.peek().clone() {
            let span = self.bump();
            Ok(Spanned { value, span })
        } else {
            Err(self.unexpected(expected))
        }
    }

    /// Reads a doc block token, if one is next. The text starts after `/**`.
    fn doc_block(&mut self) -> Option<DocBlock> {
        let Tok::Doc(inner) = self.peek().clone() else { return None };
        let span = self.bump();
        let mut doc = parse_doc(&inner, span.start + 3);
        doc.span = span;
        Some(doc)
    }

    /// The file's items: one `export default function` and its inline `interface`s, or, in a `.struct.rein`
    /// file, one `export default interface`. The checker decides which items a file may hold.
    fn file(&mut self, f: &mut Function) -> Result<(), Diagnostic> {
        loop {
            if *self.peek() == Tok::Import {
                if self.items {
                    return Err(Diagnostic::error(self.span(), IMPORTS_FIRST));
                }
                let import = imports::parse_import(&self.toks, &mut self.pos)?;
                imports::add(&mut self.imports, import)?;
                continue;
            }
            let mut timeout = self.timeout_annotation()?;
            let doc = self.doc_block();
            if *self.peek() == Tok::Import {
                return Err(Diagnostic::error(doc.map_or(self.span(), |d| d.span), IMPORTS_FIRST));
            }
            // The annotation may also sit between the doc comment and `export`, as the doc must stay right above it.
            if let Some(second) = self.timeout_annotation()? {
                if timeout.is_some() {
                    return Err(Diagnostic::error(second.span, ONE_TIMEOUT));
                }
                timeout = Some(second);
            }
            self.items = true;
            if self.is_word("interface") {
                if let Some(t) = &timeout {
                    return Err(Diagnostic::error(t.span, TIMEOUT_ON_FUNCTION));
                }
                let s = self.struct_decl(doc, None, false)?;
                f.structs.push(s);
                continue;
            }
            if *self.peek() == Tok::Export {
                let found = self.peek().describe();
                let export = self.bump();
                let default = *self.peek() == Tok::Default;
                if default {
                    self.bump();
                }
                if self.is_word("interface") {
                    if let Some(t) = &timeout {
                        return Err(Diagnostic::error(t.span, TIMEOUT_ON_FUNCTION));
                    }
                    let s = self.struct_decl(doc, Some(export), default)?;
                    f.structs.push(s);
                    continue;
                }
                if !default && matches!(self.peek(), Tok::LBrace | Tok::Star) {
                    let message = "`export ... from` is not supported; write `import { name } from \"path\";`";
                    return Err(Diagnostic::error(self.span(), message));
                }
                if !default {
                    return Err(self.unexpected("`default`"));
                }
                if f.name.is_some() {
                    return Err(Diagnostic::error(
                        export,
                        format!("expected end of file, found {found}; a file holds one `export default function`"),
                    ));
                }
                self.function(f, doc, export, timeout)?;
                continue;
            }
            if let Some(t) = &timeout {
                return Err(Diagnostic::error(t.span, TIMEOUT_ON_FUNCTION));
            }
            if let Some(doc) = doc {
                return Err(Diagnostic::error(doc.span, DOC_PLACES));
            }
            match self.peek() {
                Tok::Eof if f.name.is_some() || f.exported_struct().is_some() => break,
                Tok::Eof => return Err(self.unexpected("`export default function`")),
                _ if f.name.is_some() => {
                    return Err(Diagnostic::error(
                        self.span(),
                        format!(
                            "expected end of file, found {}; a file holds one `export default function`",
                            self.peek().describe()
                        ),
                    ));
                }
                _ => return Err(self.unexpected("`export default function`")),
            }
        }
        // An inline struct parameter binds now. A `@./` struct binds when the project loads.
        if let Some(StructRef::Local(name)) = f.struct_param().map(|p| p.ty.clone()) {
            let found = f.structs.iter().find(|s| s.name.value == name.value).cloned().ok_or_else(|| {
                format!("cannot find struct `{0}`; declare `interface {0} {{ ... }}` in this file", name.value)
            });
            f.bind_struct(found);
        }
        for (answer, r) in f.answer_struct_refs() {
            if let StructRef::Local(name) = r {
                let found = f.structs.iter().find(|s| s.name.value == name.value).cloned().ok_or_else(|| {
                    format!("cannot find struct `{0}`; declare `interface {0} {{ ... }}` in this file", name.value)
                });
                f.bind_answer_struct(&answer, found);
            }
        }
        if let Some(d) = imports::clash(&self.imports, f) {
            return Err(d);
        }
        Ok(())
    }

    /// The built-in format a name stands for. A file's own `interface` or import of that name wins: a local
    /// type shadows a built-in format, as in TypeScript.
    fn format_named(&self, word: &str) -> Option<Format> {
        if self.local_types.contains(word) || imports::is_import(&self.imports, word) {
            return None;
        }
        Format::from_name(word)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Ident(w) if w == word)
    }

    /// `@timeout(VALUE)` above a function: the budget as written. `None` when the next item is not one.
    fn timeout_annotation(&mut self) -> Result<Option<Spanned<String>>, Diagnostic> {
        let is_timeout = matches!(self.peek(), Tok::Ref(path) if path == "timeout") && *self.next_tok() == Tok::LParen;
        if !is_timeout {
            return Ok(None);
        }
        self.bump();
        self.bump();
        let value = self.budget("a budget such as `@timeout(\"10m\")`, or `@timeout(0)` for no limit")?;
        self.expect(Tok::RParen, "`)`")?;
        Ok(Some(value))
    }

    /// A budget, a number or a string, as written. `expected` says what to write, in the error.
    fn budget(&mut self, expected: &str) -> Result<Spanned<String>, Diagnostic> {
        match self.peek().clone() {
            Tok::Str(value) | Tok::Num(value) => {
                let span = self.bump();
                Ok(Spanned { value, span })
            }
            _ => Err(self.unexpected(expected)),
        }
    }

    /// The value after `??`, as an answer is written: `true`, `false`, a tag, fixed text, or a struct literal as JSON
    /// text. Its kind must match `ty`; the checker tests the tag and the struct fields against the answer's type.
    fn fallback(&mut self, ty: &InputType) -> Result<String, Diagnostic> {
        let span = self.span();
        let kind_error = |what: &str| Diagnostic::error(span, format!("this answer takes {what} after `??`"));
        if let InputType::Callback = ty {
            return Err(Diagnostic::error(span, "a callback answer takes no fallback: remove `?? value`"));
        }
        if let InputType::Struct(_) = ty {
            if *self.peek() != Tok::LBrace {
                return Err(kind_error("a struct with every field, such as `{ done: false }`"));
            }
        } else {
            let (value, quoted) = self.fallback_field()?;
            return match (ty, value) {
                (InputType::Bool, serde_json::Value::Bool(b)) => Ok(b.to_string()),
                (InputType::Bool, _) => Err(kind_error("`true` or `false`")),
                (InputType::Choice(_), serde_json::Value::String(tag)) if quoted => Ok(tag),
                (InputType::Choice(_), _) => Err(kind_error("one of its tags in quotes, such as `\"skipped\"`")),
                (InputType::Text | InputType::Format(_), serde_json::Value::String(text)) if !quoted => Ok(text),
                (InputType::Text | InputType::Format(_), _) => Err(kind_error("fixed text in backticks, such as `none`")),
                (InputType::Callback | InputType::Struct(_), _) => unreachable!("a callback and a struct return above"),
            };
        }
        self.bump();
        let mut fields = serde_json::Map::new();
        while *self.peek() != Tok::RBrace {
            let name = self.ident("a field name")?;
            self.expect(Tok::Colon, "`:`")?;
            let (value, _) = self.fallback_field()?;
            if fields.insert(name.value.clone(), value).is_some() {
                return Err(Diagnostic::error(name.span, format!("field `{}` is given twice in the fallback", name.value)));
            }
            if *self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        self.expect(Tok::RBrace, "`}`")?;
        Ok(serde_json::Value::Object(fields).to_string())
    }

    /// One literal of a fallback: `true` or `false`, a tag in quotes, or fixed text in backticks. The flag is true for a
    /// tag in quotes, so text and a tag stay apart.
    fn fallback_field(&mut self) -> Result<(serde_json::Value, bool), Diagnostic> {
        let quoted = matches!(self.peek(), Tok::Str(_));
        let value = match self.peek().clone() {
            Tok::Ident(w) if w == "true" || w == "false" => serde_json::Value::Bool(w == "true"),
            Tok::Str(tag) => serde_json::Value::String(tag),
            // shortcut: fixed text only, no names; allow names once a fallback is evaluated with the caller's values.
            Tok::Template(pieces) if pieces.iter().all(|p| matches!(p, Piece::Text(_))) => {
                serde_json::Value::String(pieces.iter().map(|p| if let Piece::Text(t) = p { t.as_str() } else { "" }).collect())
            }
            Tok::Template(_) => return Err(Diagnostic::error(self.span(), FALLBACK_NAMES)),
            Tok::LBrace => return Err(Diagnostic::error(self.span(), "a fallback field takes `true`, `false`, a tag or fixed text; a struct inside a struct is not supported yet")),
            _ => return Err(Diagnostic::error(self.span(), FALLBACK)),
        };
        self.bump();
        Ok((value, quoted))
    }

    /// The options of `request`: `{ timeout: "3m" }`, or nothing. Returns the timeout, as written.
    fn request_options(&mut self) -> Result<Option<Spanned<String>>, Diagnostic> {
        if *self.peek() != Tok::LBrace {
            return Ok(None);
        }
        self.bump();
        let mut timeout = None;
        while *self.peek() != Tok::RBrace {
            let key = self.ident("`timeout`")?;
            if key.value != "timeout" {
                return Err(Diagnostic::error(key.span, REQUEST_OPTIONS));
            }
            if timeout.is_some() {
                return Err(Diagnostic::error(key.span, "`timeout` is given twice"));
            }
            self.expect(Tok::Colon, "`:`")?;
            timeout = Some(self.budget("a budget such as `\"3m\"`, or `0` for no limit")?);
            if *self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        self.expect(Tok::RBrace, "`}`")?;
        Ok(timeout)
    }

    /// `function NAME(params) block`, after `export default`. `export` is the span of the `export` keyword.
    /// `timeout` is the `@timeout` above it, if any.
    fn function(
        &mut self,
        f: &mut Function,
        doc: Option<DocBlock>,
        export: Span,
        timeout: Option<Spanned<String>>,
    ) -> Result<(), Diagnostic> {
        f.timeout = timeout;
        if let Some(doc) = doc {
            f.description = Some(doc.description.clone());
            f.doc = Some(doc);
        }
        if self.is_word("async") {
            f.async_span = Some(self.bump());
            f.is_async = true;
        }
        self.expect(Tok::Function, "`function`")?;
        let name = self.ident("function name")?;
        f.header = export.to(name.span);
        f.name = Some(name);
        self.expect(Tok::LParen, "`(`")?;
        while *self.peek() != Tok::RParen {
            let doc = self.doc_block();
            if *self.peek() == Tok::LBrace {
                if let Some(doc) = doc {
                    return Err(Diagnostic::error(
                        doc.span,
                        "a struct parameter has no doc comment; document each field in its `interface`",
                    ));
                }
                f.params.push(Param::Struct(self.struct_param()?));
            } else {
                let input = self.param(doc, true)?;
                f.inputs.push(input.clone());
                f.params.push(Param::Scalar(Box::new(input)));
            }
            if *self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        self.expect(Tok::RParen, "`)`")?;
        f.body = self.block()?;
        f.span = export.to(self.last_span());
        Ok(())
    }

    /// `{ a, b }: Name` or `{ a, b }: @./name`.
    fn struct_param(&mut self) -> Result<StructParam, Diagnostic> {
        let start = self.bump();
        let mut fields = Vec::new();
        while *self.peek() != Tok::RBrace {
            fields.push(self.ident("field name")?);
            if *self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        self.expect(Tok::RBrace, "`}`")?;
        self.expect(Tok::Colon, "`:`")?;
        let ty = match self.peek().clone() {
            Tok::Ref(path) => StructRef::Ref(Spanned { value: path, span: self.bump() }),
            Tok::Ident(name) => {
                let span = self.bump();
                imports::struct_ref(&mut self.imports, &name, span)?
            }
            _ => return Err(self.unexpected("a struct name, or an imported struct")),
        };
        Ok(StructParam { fields, ty, span: start.to(self.last_span()) })
    }

    /// `interface Name { /** doc */ field: type; ... }`. A field ends with `;`, `,`, or nothing.
    fn struct_decl(&mut self, doc: Option<DocBlock>, export: Option<Span>, default: bool) -> Result<Struct, Diagnostic> {
        let start = export.unwrap_or_else(|| self.span());
        self.bump();
        let name = self.ident("struct name")?;
        self.expect(Tok::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while *self.peek() != Tok::RBrace {
            let doc = self.doc_block();
            fields.push(self.param(doc, false)?);
            if matches!(self.peek(), Tok::Semi | Tok::Comma) {
                self.bump();
            }
        }
        self.bump();
        Ok(Struct { name, doc, fields, export, default, span: start.to(self.last_span()) })
    }

    /// `IDENT : type`. `doc` is the doc block of the parameter or field, when it has one. A parameter names a
    /// struct type only when it is destructured, so `x: Name` gets its own message.
    fn param(&mut self, doc: Option<DocBlock>, param: bool) -> Result<Input, Diagnostic> {
        let name = self.ident(if param { "parameter name" } else { "field name" })?;
        self.expect(Tok::Colon, "`:`")?;
        let struct_type = match self.peek() {
            Tok::Ref(p) => Some(format!("@{p}")),
            Tok::Ident(w) if w != "string" && self.format_named(w).is_none() && !imports::is_schema(&self.imports, w) => {
                Some(w.clone())
            }
            _ => None,
        };
        if let (true, Some(ty)) = (param, struct_type) {
            return Err(Diagnostic::error(
                self.span(),
                format!("a struct parameter is destructured: write `{{ field, ... }}: {ty}`"),
            ));
        }
        let ty = self.param_type()?;
        let default = self.default_value(&ty)?;
        let span = name.span.to(self.last_span());
        // A missing doc block gives an empty description; the checker reports it.
        let description = doc.as_ref().map_or_else(
            || Spanned { value: String::new(), span: name.span },
            |d| d.description.clone(),
        );
        Ok(Input { span, name, ty, description, doc, default })
    }

    /// `= "value"` after a `string` parameter: the value a caller that omits it gets. Only a `string` has one.
    fn default_value(&mut self, ty: &InputType) -> Result<Option<Spanned<String>>, Diagnostic> {
        if *self.peek() != Tok::Assign {
            return Ok(None);
        }
        if !matches!(ty, InputType::Text) {
            return Err(Diagnostic::error(self.span(), "only a `string` parameter can have a default, like `name: string = \"-\"`".to_string()));
        }
        self.bump();
        self.string("a string default, like \"-\"").map(Some)
    }

    /// The type of a `request` answer: a struct name or a `@./` reference, or a scalar type. The checker accepts a struct.
    fn answer_type(&mut self) -> Result<InputType, Diagnostic> {
        match self.peek().clone() {
            Tok::Ref(path) => Ok(InputType::Struct(StructRef::Ref(Spanned { value: path, span: self.bump() }))),
            Tok::Ident(name) if name != "string" && self.format_named(&name).is_none() && !imports::is_schema(&self.imports, &name) => {
                let span = self.bump();
                Ok(InputType::Struct(imports::struct_ref(&mut self.imports, &name, span)?))
            }
            _ => self.param_type(),
        }
    }

    /// `boolean`, `string`, `@` (a callback), a format type such as `Iri`, or a union of strings with an optional
    /// leading `|`.
    fn param_type(&mut self) -> Result<InputType, Diagnostic> {
        if *self.peek() == Tok::At {
            self.bump();
            return Ok(InputType::Callback);
        }
        if *self.peek() == Tok::Boolean {
            self.bump();
            return Ok(InputType::Bool);
        }
        if matches!(self.peek(), Tok::Ident(w) if w == "string") {
            self.bump();
            return Ok(InputType::Text);
        }
        if let Tok::Ident(w) = self.peek() {
            if let Some(format) = self.format_named(w) {
                self.bump();
                return Ok(InputType::Format(FormatType::Builtin(format)));
            }
        }
        if let Tok::Ident(w) = self.peek().clone() {
            let span = self.span();
            if let Some(schema) = imports::schema_ref(&mut self.imports, &w, span) {
                self.bump();
                return Ok(InputType::Format(FormatType::Schema(schema)));
            }
        }
        if *self.peek() == Tok::Pipe {
            self.bump();
        }
        let example = "Iri";
        let expected = format!("`boolean`, `string`, a format type like `{example}`, or a string type, like \"green\"");
        let mut members = vec![self.string(&expected)?];
        while *self.peek() == Tok::Pipe {
            self.bump();
            members.push(self.string("a string type, like \"green\"")?);
        }
        Ok(InputType::Choice(members))
    }

    fn stmt(&mut self) -> Result<Stmt, Diagnostic> {
        match self.peek() {
            Tok::If => self.if_stmt(),
            Tok::Switch => self.switch_stmt(),
            Tok::Return => self.return_stmt(),
            Tok::Default => Err(no_default(self.span())),
            Tok::Else => Err(Diagnostic::error(self.span(), NO_ELSE)),
            Tok::Doc(_) => {
                let doc = self.doc_block().ok_or_else(|| self.unexpected("statement"))?;
                if matches!(self.peek(), Tok::Ident(w) if w == "await") {
                    return Err(Diagnostic::error(self.span(), AWAIT_NEEDS_CONST));
                }
                if !matches!(self.peek(), Tok::Reserved(w) if w == "const") {
                    return Err(Diagnostic::error(doc.span, DOC_PLACES));
                }
                if self.bool_const_next() {
                    return self.const_stmt(Some(doc));
                }
                self.request_stmt(Some(doc))
            }
            Tok::Reserved(word) if word == "const" && self.bool_const_next() => {
                self.const_stmt(None)
            }
            Tok::Reserved(word) if word == "const" => self.request_stmt(None),
            Tok::Ident(word) if word == "await" => Err(Diagnostic::error(self.span(), AWAIT_NEEDS_CONST)),
            Tok::Reserved(word) => {
                let message = match word.as_str() {
                    "for" | "while" | "do" => "Rein has no loops yet",
                    _ => "Rein has no variables",
                };
                Err(Diagnostic::error(self.span(), message))
            }
            _ => Err(self.unexpected("statement")),
        }
    }

    fn if_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        let start = self.bump();
        self.expect(Tok::LParen, "`(`")?;
        let cond = self.expr()?;
        self.expect(Tok::RParen, "`)`")?;
        let then = self.block()?;
        if *self.peek() == Tok::Else {
            return Err(Diagnostic::error(self.span(), NO_ELSE));
        }
        Ok(Stmt::If { cond, then, span: start.to(self.last_span()) })
    }

    fn switch_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        let start = self.bump();
        self.expect(Tok::LParen, "`(`")?;
        let subject = self.path("parameter name")?;
        self.expect(Tok::RParen, "`)`")?;
        self.expect(Tok::LBrace, "`{`")?;
        let mut cases = Vec::new();
        // Labels with no body yet. They join the next body, so `case "a": case "b": return x;` is one group.
        let mut pending: Vec<Spanned<String>> = Vec::new();
        loop {
            match self.peek() {
                Tok::Case => {
                    self.bump();
                    pending.push(self.string("case value in quotes")?);
                    self.expect(Tok::Colon, "`:`")?;
                }
                Tok::Default => return Err(no_default(self.span())),
                Tok::RBrace => break,
                _ => {
                    if pending.is_empty() {
                        return Err(self.unexpected("`case`"));
                    }
                    let body = self.clause_body()?;
                    cases.push(Case { values: std::mem::take(&mut pending), body });
                }
            }
        }
        if !pending.is_empty() {
            // Labels at the end with no body. The checker reports them as a fallthrough.
            cases.push(Case { values: pending, body: Vec::new() });
        }
        self.expect(Tok::RBrace, "`}`")?;
        Ok(Stmt::Switch { subject, cases, span: start.to(self.last_span()) })
    }

    /// A clause body: a block, or statements up to the next label or `}`.
    fn clause_body(&mut self) -> Result<Vec<Stmt>, Diagnostic> {
        if *self.peek() == Tok::LBrace {
            return self.block();
        }
        let mut stmts = Vec::new();
        while !matches!(self.peek(), Tok::Case | Tok::RBrace) {
            stmts.push(self.stmt()?);
        }
        Ok(stmts)
    }

    /// `return "text";` or `return importedName;`. The semicolon is optional.
    fn return_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        let start = self.bump();
        if *self.peek() == Tok::Semi || *self.peek() == Tok::RBrace {
            return Err(Diagnostic::error(start, "`return` needs a value: a string, a template, or an imported function"));
        }
        let (value, span) = match self.peek().clone() {
            Tok::Str(s) => {
                let span = self.bump();
                (ReturnValue::Text(Spanned { value: s, span }), span)
            }
            Tok::Template(_) => {
                let lit = self.template_lit()?;
                let span = lit.span;
                (ReturnValue::Template(lit), span)
            }
            Tok::Ref(path) => {
                if *self.next_tok() == Tok::LParen {
                    let call = self.call()?;
                    let span = call.span;
                    (ReturnValue::Call(call), span)
                } else {
                    let span = self.bump();
                    (ReturnValue::Ref(Spanned { value: path, span }), span)
                }
            }
            Tok::Ident(word) if word == "await" => return Err(Diagnostic::error(self.span(), AWAIT_NEEDS_CONST)),
            Tok::Ident(name) if *self.next_tok() != Tok::LParen && imports::is_import(&self.imports, &name) => {
                let span = self.bump();
                (ReturnValue::Ref(imports::reference(&mut self.imports, &name, span)?), span)
            }
            Tok::Ident(_) if *self.next_tok() == Tok::LParen => {
                let call = self.call()?;
                let span = call.span;
                (ReturnValue::Call(call), span)
            }
            // A bare name that is not an import: a callback parameter, such as `return then;`.
            Tok::Ident(value) => {
                let span = self.bump();
                (ReturnValue::Callback(Spanned { value, span }), span)
            }
            _ => return Err(self.unexpected("a string, a template literal, or an imported function")),
        };
        if *self.peek() == Tok::Semi {
            self.bump();
        }
        Ok(Stmt::Return(Spanned { value, span: start.to(span) }))
    }

    /// True when the tokens at the position are `const name = ...` or `const name: boolean = ...`, and the value
    /// is not an `await`. Such a `const` is a condition, not an answer.
    fn bool_const_next(&self) -> bool {
        let at = |k: usize| self.toks.get(self.pos + k).map(|(t, _)| t);
        let rhs = match (at(2), at(3)) {
            (Some(Tok::Assign), _) => 3,
            (Some(Tok::Colon), Some(Tok::Boolean)) => 5,
            _ => return false,
        };
        matches!(at(1), Some(Tok::Ident(_)))
            && at(rhs - 1) == Some(&Tok::Assign)
            && !matches!(at(rhs), Some(Tok::Ident(w)) if w == "await")
    }

    /// `/** doc */ const name = condition;` or `const name: boolean = condition;`. The doc comment is optional and
    /// labels the decision in the graph. The semicolon is optional.
    fn const_stmt(&mut self, doc: Option<DocBlock>) -> Result<Stmt, Diagnostic> {
        let start = self.bump();
        let name = self.ident("const name")?;
        if *self.peek() == Tok::Colon {
            self.bump();
            self.expect(Tok::Boolean, "`boolean`")?;
        }
        self.expect(Tok::Assign, "`=`")?;
        // A text value is not a condition: it gets the same message as any other variable.
        if matches!(self.peek(), Tok::Str(_) | Tok::Template(_)) {
            return Err(Diagnostic::error(start, NO_VARIABLES));
        }
        let cond = self.expr()?;
        if *self.peek() == Tok::Semi {
            self.bump();
        }
        let span = start.to(self.last_span());
        let description = doc.as_ref().map_or_else(
            || Spanned {
                value: String::new(),
                span: name.span,
            },
            |d| d.description.clone(),
        );
        let value = Input {
            span: name.span.to(self.last_span()),
            name,
            ty: InputType::Bool,
            description,
            doc,
            default: None,
        };
        Ok(Stmt::Const {
            value: Box::new(value),
            cond,
            span,
        })
    }

    /// `/** question */ const name: type = await request(arg);`. The semicolon is optional.
    fn request_stmt(&mut self, doc: Option<DocBlock>) -> Result<Stmt, Diagnostic> {
        let start = self.bump();
        let Some(doc) = doc else {
            return Err(Diagnostic::error(start, NO_VARIABLES));
        };
        let name = self.ident("answer name")?;
        self.expect(Tok::Colon, "`:`")?;
        let ty = self.answer_type()?;
        if *self.peek() != Tok::Assign {
            return Err(Diagnostic::error(start, NO_VARIABLES));
        }
        self.bump();
        if !matches!(self.peek(), Tok::Ident(w) if w == "await") {
            return Err(Diagnostic::error(start, NO_VARIABLES));
        }
        self.bump();
        let (awaited, mut close) = self.awaited()?;
        let mut fallback = None;
        if *self.peek() == Tok::QuestionQuestion {
            self.bump();
            let start = self.span();
            let value = self.fallback(&ty)?;
            close = self.last_span();
            fallback = Some(Spanned { value, span: start.to(close) });
        }
        if *self.peek() == Tok::Semi {
            self.bump();
        }
        let span = start.to(close);
        let description = doc.description.clone();
        let response = Input { span: name.span.to(close), name, ty, description, doc: Some(doc), default: None };
        Ok(Stmt::Request { response: Box::new(response), awaited, fallback, span })
    }

    /// What follows `await`: `request(arg)`, or a reference with optional arguments (a call with return).
    /// Returns it with the span of its last token.
    fn awaited(&mut self) -> Result<(Awaited, Span), Diagnostic> {
        if let Tok::Ref(path) = self.peek().clone() {
            if *self.next_tok() == Tok::LParen {
                let call = self.call()?;
                let span = call.span;
                return Ok((Awaited::Call(ReturnValue::Call(call)), span));
            }
            let span = self.bump();
            return Ok((Awaited::Call(ReturnValue::Ref(Spanned { value: path, span })), span));
        }
        if let Tok::Ident(name) = self.peek().clone() {
            if imports::is_import(&self.imports, &name) {
                if *self.next_tok() == Tok::LParen {
                    let call = self.call()?;
                    let span = call.span;
                    return Ok((Awaited::Call(ReturnValue::Call(call)), span));
                }
                let span = self.bump();
                let target = imports::reference(&mut self.imports, &name, span)?;
                return Ok((Awaited::Call(ReturnValue::Ref(target)), span));
            }
        }
        let callee = self.ident("`request` or an imported program")?;
        if callee.value != "request" {
            return Err(Diagnostic::error(callee.span, ONLY_AWAIT));
        }
        self.expect(Tok::LParen, "`(`")?;
        let arg = self.value()?;
        if *self.peek() == Tok::Comma {
            self.bump();
        }
        let timeout = self.request_options()?;
        let close = self.expect(Tok::RParen, "`)`")?;
        Ok((Awaited::Request { callee, arg, timeout }, close))
    }

    /// A string, a template literal, or a template call. A call is only allowed here, as the argument of `request`.
    fn value(&mut self) -> Result<Value, Diagnostic> {
        match self.peek() {
            Tok::Ref(_) | Tok::Ident(_) if *self.next_tok() == Tok::LParen => Ok(Value::Call(self.call()?)),
            _ => self.text_arg(),
        }
    }

    /// The token after the current one. The last token is `Eof`, so this never runs past the end.
    fn next_tok(&self) -> &Tok {
        &self.toks[(self.pos + 1).min(self.toks.len() - 1)].0
    }

    /// A template literal token, as a value.
    fn template_lit(&mut self) -> Result<TemplateLit, Diagnostic> {
        let Tok::Template(pieces) = self.peek().clone() else {
            return Err(self.unexpected("a template literal"));
        };
        let span = self.bump();
        Ok(TemplateLit { pieces, span })
    }

    /// `callee(name=value, ...)`. The callee is a std name, or a reference. Each arg is `name=value`.
    /// A positional value parses too, so the checker can report it with the parameter it should name.
    fn call(&mut self) -> Result<Call, Diagnostic> {
        let callee = match self.peek().clone() {
            Tok::Ref(path) => {
                let span = self.bump();
                Callee::Ref(Spanned { value: path, span })
            }
            Tok::Ident(name) => {
                let span = self.bump();
                if imports::is_import(&self.imports, &name) {
                    Callee::Ref(imports::reference(&mut self.imports, &name, span)?)
                } else {
                    Callee::Std(Spanned { value: name, span })
                }
            }
            _ => return Err(self.unexpected("an imported function, or a std name")),
        };
        self.expect(Tok::LParen, "`(`")?;
        let mut args = Vec::new();
        while *self.peek() != Tok::RParen {
            args.push(self.arg()?);
            if *self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        let close = self.expect(Tok::RParen, "`)`")?;
        Ok(Call { span: callee.span().to(close), callee, args })
    }

    /// One argument of a call: `name=value`. A name is an identifier followed by `=`.
    fn arg(&mut self) -> Result<Arg, Diagnostic> {
        let name = match self.peek().clone() {
            Tok::Ident(value) if *self.next_tok() == Tok::Assign => {
                let span = self.bump();
                self.bump();
                Some(Spanned { value, span })
            }
            _ => None,
        };
        let value = self.arg_value()?;
        let span = name.as_ref().map_or(value.span(), |n| n.span.to(value.span()));
        Ok(Arg { name, value, span })
    }

    /// The value of an argument: a string, a template literal, a bare name of a `string` or callback parameter,
    /// a call, or a reference to pass to a callback parameter.
    fn arg_value(&mut self) -> Result<Value, Diagnostic> {
        if let Tok::Ref(value) = self.peek().clone() {
            if *self.next_tok() != Tok::LParen {
                let span = self.bump();
                return Ok(Value::Ref(Spanned { value, span }));
            }
        }
        if let Tok::Ident(name) = self.peek().clone() {
            if *self.next_tok() != Tok::LParen {
                let span = self.bump();
                return Ok(Value::Name(Spanned { value: name, span }));
            }
        }
        self.value()
    }

    /// A string or a template literal, as an argument.
    fn text_arg(&mut self) -> Result<Value, Diagnostic> {
        match self.peek().clone() {
            Tok::Str(value) => {
                let span = self.bump();
                Ok(Value::Str(Spanned { value, span }))
            }
            Tok::Template(_) => Ok(Value::Template(self.template_lit()?)),
            _ => Err(self.unexpected("a string or a template literal")),
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>, Diagnostic> {
        self.expect(Tok::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while *self.peek() != Tok::RBrace {
            stmts.push(self.stmt()?);
        }
        self.bump();
        Ok(stmts)
    }

    fn expr(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.and_expr()?;
        while *self.peek() == Tok::OrOr {
            self.bump();
            let right = self.and_expr()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.unary()?;
        while *self.peek() == Tok::AndAnd {
            self.bump();
            let right = self.unary()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, Diagnostic> {
        if *self.peek() == Tok::Bang {
            let span = self.bump();
            let inner = self.unary()?;
            return Ok(Expr::Not(Box::new(inner), span));
        }
        self.atom()
    }

    /// An error for `true` or `false` where a condition or a comparison value goes.
    fn bool_literal_error(&self) -> Option<Diagnostic> {
        match self.peek() {
            Tok::Ident(w) if w == "true" || w == "false" => {
                Some(Diagnostic::error(self.span(), "use the boolean parameter directly"))
            }
            _ => None,
        }
    }

    fn atom(&mut self) -> Result<Expr, Diagnostic> {
        if *self.peek() == Tok::LParen {
            self.bump();
            let inner = self.expr()?;
            self.expect(Tok::RParen, "`)`")?;
            return Ok(inner);
        }
        if let Some(d) = self.bool_literal_error() {
            return Err(d);
        }
        let var = self.path("parameter name")?;
        let equal = match self.peek() {
            Tok::EqEqEq => true,
            Tok::NotEqEq => false,
            _ => return Ok(Expr::Var(var)),
        };
        self.bump();
        if let Some(d) = self.bool_literal_error() {
            return Err(d);
        }
        let value = self.string("a string in quotes, like \"green\"")?;
        Ok(Expr::Compare { var, value, equal })
    }
}

#[cfg(test)]
#[path = "parser_tests.rs"]
pub(crate) mod tests;

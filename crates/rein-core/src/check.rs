//! Single-file checks: names, doc blocks, parameters, conditions, switches, returns, references and templates.

use std::collections::BTreeSet;

use crate::naming::{is_boolean_literal, BooleanLiteralName};
use crate::ast::{
    walk_stmts, Awaited, Binding, Callee, Call, Case, DocBlock, Expr, Function, Input, InputType, Param, Piece, ReturnValue,
    Spanned, Stmt, Struct, StructParam, StructRef, TemplateLit, Value, STRUCT_SUFFIX,
};
use crate::diagnostic::{line_col, Diagnostic, Severity, Span};
use crate::duration;
use crate::lexer::{KEYWORDS, RESERVED};
use crate::stdlib;

/// What a reference or a std name is, as the checker needs it. A template needs its parameter names.
/// A function needs the name and type of every parameter: each call site passes all of them as named arguments.
/// A value the function needs during the run comes from `await request(...)` inside it.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// `optional` names the parameters with a default, which a call may leave out.
    Function { params: Vec<(String, InputType)>, optional: Vec<String> },
    Template { params: Vec<String>, optional: Vec<String> },
    Request,
}

/// The severity of a call that omits a `boolean` or union parameter of the callee. A missing `string`
/// parameter is always an error.
///
/// While it is a warning, a callee asks for a parameter that the caller did not pass, or reuses its stored
/// answer. After the flip to `Error`, a bare hand-off back to an earlier function, like `return @./main;` to a
/// `main` with a `boolean` parameter, is an error too. Each function on the way back must take that value and
/// pass it on (`return @./main(ready=ready);`), or get it again with `await request(...)`.
// ponytail: a warning while installed programs migrate (the pre-push hook checks them); flip to `Error` after.
pub const MISSING_TYPED_ARG: Severity = Severity::Warning;

/// Template parameters, which are all `string`, with their type.
fn texts(params: Vec<String>) -> Vec<(String, InputType)> {
    params.into_iter().map(|p| (p, InputType::Text)).collect()
}

/// `1 argument` or `2 arguments`.
fn count_args(n: usize) -> String {
    if n == 1 {
        "1 argument".to_string()
    } else {
        format!("{n} arguments")
    }
}

/// Checks one function. `name` is its project path, used for the file-name rule.
/// `resolve` says what a reference path (such as `./ci/fix`) names, or why it does not resolve.
pub fn check_function<'a>(f: &'a Function, name: &str, resolve: &'a dyn Fn(&str) -> Result<Kind, String>) -> Vec<Diagnostic> {
    let mut c = Checker {
        f,
        resolve,
        out: Vec::new(),
        used: BTreeSet::new(),
        answers: Vec::new(),
        pending: Vec::new(),
        names: BTreeSet::new(),
        literals: Vec::new(),
    };
    c.out.extend(crate::naming::camel_case_names(f));
    c.out.extend(budget_errors(f));
    if let Some(stem) = name.strip_suffix(STRUCT_SUFFIX) {
        c.struct_file(stem);
        return c.out;
    }
    if !valid_name(name) {
        c.error(
            Span::default(),
            format!(
                "invalid function file name `{name}`; each `/` part must match [A-Za-z_][A-Za-z0-9_]* and must not be a keyword"
            ),
        );
    }
    c.doc(name);
    c.params();
    c.structs();
    if let Some(lit) = f.template_literal() {
        c.template(lit);
    } else if f.body.is_empty() {
        let span = f.doc.as_ref().map_or_else(Span::default, |d| d.span);
        c.error(span, "function must return something");
    } else {
        c.block(&f.body);
        if !terminates_block(f, &f.body) {
            let span = f
                .body
                .last()
                .map(Stmt::span)
                .or(f.description.as_ref().map(|d| d.span))
                .unwrap_or_default();
            c.error(span, "every path must return something; end the function with a return");
        }
        c.unused_params();
        c.unused_consts();
        if f.is_async && !has_request(&f.body) {
            if let Some(span) = f.async_span {
                c.warning(span, "`async` function has no `await`; drop `async`");
            }
        }
    }
    let literals = std::mem::take(&mut c.literals);
    c.out.extend(quoted_text(&f.body).into_iter().filter(|d| !literals.contains(&d.span)));
    c.out
}

/// The error of each budget that is not one: the `@timeout` of the function, and each `request` timeout.
fn budget_errors(f: &Function) -> Vec<Diagnostic> {
    let mut budgets: Vec<&Spanned<String>> = f.timeout.iter().collect();
    walk_stmts(&f.body, &mut |s| {
        if let Stmt::Request { awaited: Awaited::Request { timeout: Some(t), .. }, .. } = s {
            budgets.push(t);
        }
    });
    budgets
        .into_iter()
        .filter_map(|t| duration::parse(&t.value).err().map(|message| Diagnostic::error(t.span, message)))
        .collect()
}

/// The error on a quoted string where Rein wants text. Text uses backticks, so it can span lines and hold
/// `${name}`.
pub const TEXT_QUOTES: &str = "text uses backticks: write `...` instead of \"...\"";

/// An error for each quoted string in a text position: a return value, a call argument at any depth, or the
/// argument of `request`.
fn quoted_text(stmts: &[Stmt]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    crate::ast::walk_stmts(stmts, &mut |s| match s {
        Stmt::Return(r) => match &r.value {
            ReturnValue::Text(s) => out.push(Diagnostic::error(s.span, TEXT_QUOTES)),
            ReturnValue::Call(call) => call_quoted_text(call, &mut out),
            ReturnValue::Ref(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => {}
        },
        Stmt::Request { awaited: Awaited::Request { arg, .. }, .. } => value_quoted_text(arg, &mut out),
        Stmt::Request { awaited: Awaited::Call(ReturnValue::Call(call)), .. } => call_quoted_text(call, &mut out),
        Stmt::Request { .. } | Stmt::Const { .. } | Stmt::If { .. } | Stmt::Switch { .. } => {}
    });
    out
}

fn value_quoted_text(v: &Value, out: &mut Vec<Diagnostic>) {
    match v {
        Value::Str(s) => out.push(Diagnostic::error(s.span, TEXT_QUOTES)),
        Value::Call(call) => call_quoted_text(call, out),
        Value::Template(_) | Value::Name(_) | Value::Ref(_) => {}
    }
}

fn call_quoted_text(call: &Call, out: &mut Vec<Diagnostic>) {
    for arg in &call.args {
        value_quoted_text(&arg.value, out);
    }
}

/// The line limit of a function when `rein.json` sets none.
pub const DEFAULT_MAX_FUNCTION_LINES: u64 = 40;

/// The default most characters a line may hold. It is Prettier's default `printWidth`.
pub const DEFAULT_MAX_LINE_LENGTH: u64 = 80;

/// The most branches of logic one program may have. More means it has more than one responsibility.
/// No `rein.json` setting raises it.
pub const MAX_PROGRAM_BRANCHES: usize = 20;

/// Checks every line of a file. A line holds at most `max` characters. A character is a Unicode scalar value,
/// not a byte, and a tab counts as one. A longer line is an error on its overflow: from character `max + 1` to
/// the end of the line.
pub fn check_line_length(text: &str, max: u64) -> Vec<Diagnostic> {
    let limit = usize::try_from(max).unwrap_or(usize::MAX);
    let mut diags = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let line_text = line.strip_suffix('\r').unwrap_or(line);
        if let Some((over, _)) = line_text.char_indices().nth(limit) {
            let chars = line_text.chars().count();
            diags.push(Diagnostic::error(
                Span::new(start + over, start + line_text.len()),
                format!(
                    "line has {chars} characters; the limit is {max}. Break the line; a long text can be a template (backticks) that spans lines"
                ),
            ));
        }
        start += line.len() + 1;
    }
    diags
}

/// Checks the blank lines around each `if` of a function. The line above an `if` is empty, unless the `if` is the
/// first statement of its block. The line below an `if` block's closing `}` is empty, unless the next non-empty line
/// is a `}` or the file ends. These are warnings, so a program with them still runs. `text` is the file's source.
pub fn check_if_blank_lines(f: &Function, text: &str) -> Vec<Diagnostic> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    if_blank_lines_in(&f.body, &lines, text, &mut out);
    out
}

fn if_blank_lines_in(stmts: &[Stmt], lines: &[&str], text: &str, out: &mut Vec<Diagnostic>) {
    for (i, stmt) in stmts.iter().enumerate() {
        match stmt {
            Stmt::If { then, span, .. } => {
                let (first, _) = line_col(text, span.start);
                let (close, _) = line_col(text, span.end);
                let blank_above = first == 0 || lines[first - 1].trim().is_empty();
                if i > 0 && !blank_above {
                    out.push(Diagnostic::warning(Span::new(span.start, span.start + "if".len()), "add an empty line before `if`"));
                }
                if !blank_below_block(lines, close) {
                    out.push(Diagnostic::warning(Span::new(span.end - 1, span.end), "add an empty line after the `if` block"));
                }
                if_blank_lines_in(then, lines, text, out);
            }
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    if_blank_lines_in(&case.body, lines, text, out);
                }
            }
            Stmt::Request { .. } | Stmt::Const { .. } | Stmt::Return(_) => {}
        }
    }
}

/// True when the line after the closing `}` at line `close` is empty, or the next non-empty line is a `}`, or no
/// non-empty line follows.
fn blank_below_block(lines: &[&str], close: usize) -> bool {
    let rest = &lines[close + 1..];
    match rest.iter().find(|l| !l.trim().is_empty()) {
        None => true,
        Some(next) => rest[0].trim().is_empty() || next.trim_start().starts_with('}'),
    }
}

/// Checks the length of one function file. The function's lines run from its `export default` line to its
/// closing `}`, both included. Blank and comment lines count. The doc comment above it does not.
/// `text` is the file's source, and `max` the limit. Longer than `max` is an error on the function header.
pub fn check_length(f: &Function, name: &str, text: &str, max: u64) -> Vec<Diagnostic> {
    if f.name.is_none() {
        return Vec::new();
    }
    let (first, _) = line_col(text, f.span.start);
    let (last, _) = line_col(text, f.span.end);
    let lines = (last - first + 1) as u64;
    if lines <= max {
        return Vec::new();
    }
    vec![Diagnostic::error(
        f.header,
        format!(
            "function `{name}` has {lines} lines; the limit is {max}. Move part of it into its own function and import it by name"
        ),
    )]
}

fn has_request(stmts: &[Stmt]) -> bool {
    let mut found = false;
    crate::ast::walk_stmts(stmts, &mut |s| found |= matches!(s, Stmt::Request { .. }));
    found
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|seg| {
            let mut chars = seg.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !KEYWORDS.contains(&seg)
                && !RESERVED.contains(&seg)
        })
}

fn terminates_block(f: &Function, stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| stmt_terminates(f, s))
}

fn stmt_terminates(f: &Function, s: &Stmt) -> bool {
    match s {
        Stmt::Request { .. } | Stmt::Const { .. } | Stmt::If { .. } => false,
        Stmt::Return(_) => true,
        Stmt::Switch { subject, cases, .. } => {
            let covers = missing_members(f, &subject.value, cases).is_empty();
            cases.iter().all(|c| terminates_block(f, &c.body)) && covers
        }
    }
}

/// Members of the subject union that no case names. Empty when the subject is not a union.
fn missing_members<'a>(f: &'a Function, subject: &str, cases: &[Case]) -> Vec<&'a Spanned<String>> {
    match f.input(subject).or_else(|| f.response(subject)).map(|i| &i.ty) {
        Some(InputType::Choice(members)) => members
            .iter()
            .filter(|m| !cases.iter().any(|c| c.values.iter().any(|v| v.value == m.value)))
            .collect(),
        _ => Vec::new(),
    }
}

/// A struct answer has no value of its own; only its fields do.
pub fn struct_in_use(name: &str) -> String {
    format!("`{name}` is a struct answer; read one of its fields, like `{name}.field`")
}

/// The error for a callback used as a value: in a condition, a switch, a template literal, or a text argument.
pub fn callback_in_use(name: &str) -> String {
    format!("`{name}` is a callback; return it (`return {name};`) or pass it to a callback parameter")
}

/// The error for a callback as a `request` answer, or as a field of one.
const CALLBACK_ANSWER: &str = "a callback is not an answer; the caller passes it";

/// A `string` or format input cannot decide a branch. A condition and a switch subject both give this error.
/// The input's kind is `a string input`, or `an input of type` followed by the format type name.
pub fn string_in_condition(name: &str, ty: &InputType) -> String {
    let kind = match ty {
        InputType::Format(f) => format!("an input of type `{}`", f.name()),
        _ => "a string input".to_string(),
    };
    format!("`{name}` is {kind}; a condition cannot read it; use a `boolean` or a union instead")
}

/// The most operands a condition may hold before it is a warning.
pub const MAX_OPERANDS: usize = 2;

/// The operands of a condition: each parameter or comparison. `!` adds none, so `!(a || b)` has 2.
fn operand_count(e: &Expr) -> usize {
    match e {
        Expr::Var(_) | Expr::Compare { .. } => 1,
        Expr::Not(inner, _) => operand_count(inner),
        Expr::And(a, b) | Expr::Or(a, b) => operand_count(a) + operand_count(b),
    }
}

fn members_text(members: &[Spanned<String>]) -> String {
    members.iter().map(|o| format!("`{}`", o.value)).collect::<Vec<_>>().join(", ")
}

/// `` `a` ``, `` `a` and `b` ``, or `` `a`, `b` and `c` ``.
fn and_list(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => quoted.concat(),
    }
}

/// The names a parameter brings: its own name, or the names in `{ }`.
fn written_names(p: &Param) -> Vec<String> {
    match p {
        Param::Scalar(i) => vec![i.name.value.clone()],
        Param::Struct(s) => s.fields.iter().map(|n| n.value.clone()).collect(),
    }
}

const STRUCT_FILE_ONLY: &str = "a `.struct.rein` file holds one `export default interface` and nothing else";

struct Checker<'a> {
    f: &'a Function,
    resolve: &'a dyn Fn(&str) -> Result<Kind, String>,
    out: Vec<Diagnostic>,
    /// Parameters used in a condition, a switch subject, or a template.
    used: BTreeSet<String>,
    /// `const` answers visible here: declared earlier in an enclosing block.
    answers: Vec<Input>,
    /// Answer names declared later in an enclosing block. Using one of them early is an error.
    pending: Vec<String>,
    /// Every answer name seen in the function, for the duplicate-name rule.
    names: BTreeSet<String>,
    /// Quoted union members passed as arguments, like `task="merge"`. They are values, not text.
    literals: Vec<Span>,
}

impl<'a> Checker<'a> {
    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.out.push(Diagnostic::error(span, msg));
    }

    fn warning(&mut self, span: Span, msg: impl Into<String>) {
        self.out.push(Diagnostic::warning(span, msg));
    }

    fn unknown(&mut self, name: &Spanned<String>) {
        let (base, field) = name.value.split_once('.').unwrap_or((&name.value, ""));
        let known = self.answers.iter().any(|i| i.name.value == base);
        if let (true, Some(Ok(s))) = (known && !field.is_empty(), self.f.answer_struct(base)) {
            let fields: Vec<&str> = s.fields.iter().map(|f| f.name.value.as_str()).collect();
            self.error(name.span, format!("`{field}` is not a field of `{}`; fields are {}", s.name.value, fields.join(", ")));
        } else if self.pending.iter().any(|p| p == base) {
            self.error(name.span, format!("`{}` is used before it is declared", name.value));
        } else {
            self.error(name.span, format!("unknown parameter `{}`", name.value));
        }
    }

    /// What a name refers to here: an answer declared earlier in an enclosing block, or a parameter.
    fn lookup(&self, name: &str) -> Option<InputType> {
        if let Some((base, _)) = name.split_once('.') {
            let known = self.answers.iter().any(|i| i.name.value == base);
            return self.f.response(name).filter(|_| known).map(|i| i.ty.clone());
        }
        self.answers
            .iter()
            .rev()
            .find(|i| i.name.value == name)
            .map(|i| i.ty.clone())
            .or_else(|| self.f.input(name).map(|i| i.ty.clone()))
    }

    /// A value of `string`, a template literal, a bare name of a `string` parameter, or a call.
    /// A call here is not a hand-off: only a `return` hands the agent to a function.
    fn value(&mut self, v: &Value) {
        match v {
            Value::Str(_) => {}
            Value::Template(lit) => self.template_names(lit),
            Value::Name(name) => self.string_arg(name),
            Value::Call(call) => self.call(call, false),
            Value::Ref(r) => self.error(r.span, format!("`@{}` is a reference; only a callback (`@`) parameter takes one", r.value)),
        }
    }

    /// The value of an argument that binds to no parameter: it has no type, so a bare name is only a use.
    fn unbound_value(&mut self, v: &Value) {
        match v {
            Value::Name(name) if is_boolean_literal(&name.value) => {}
            Value::Ref(_) => {}
            Value::Name(name) => {
                self.used.insert(name.value.clone());
                if self.lookup(&name.value).is_none() {
                    self.unknown(name);
                }
            }
            other => self.value(other),
        }
    }

    /// The value of a callback argument: a reference to a function that takes no arguments, or the name of a
    /// callback parameter of this function.
    fn callback_arg(&mut self, v: &Value, param: &str) {
        match v {
            Value::Ref(r) => self.returned_ref(r),
            Value::Name(name) => {
                self.used.insert(name.value.clone());
                match self.lookup(&name.value) {
                    Some(InputType::Callback) => {}
                    None => self.unknown(name),
                    _ => self.error(name.span, format!("`{}` is not a callback; `{param}` takes a reference like `@./name`", name.value)),
                }
            }
            other => self.error(other.span(), format!("`{param}` is a callback; pass a reference like `{param}=@./name`")),
        }
    }

    /// A bare name as a call argument: it must be a `string` parameter of this function.
    fn string_arg(&mut self, name: &Spanned<String>) {
        self.used.insert(name.value.clone());
        match self.lookup(&name.value) {
            Some(InputType::Text | InputType::Format(_)) => {}
            Some(InputType::Callback) => self.error(name.span, callback_in_use(&name.value)),
            None if name.value.contains('.') => self.unknown(name),
            _ => self.error(name.span, format!("`{}` is not a string input", name.value)),
        }
    }

    /// Rules for the function's doc block: its presence, the description, and its tags.
    /// Every function must say what it decides; there is no flag to skip this.
    fn doc(&mut self, name: &str) {
        let f = self.f;
        let Some(doc) = &f.doc else {
            self.error(
                Span::default(),
                format!("missing doc comment on `{name}`; put /** description */ right before `export default function`"),
            );
            return;
        };
        if f.description.as_ref().is_none_or(|d| d.value.trim().is_empty()) {
            self.error(doc.span, format!("empty description on `{name}`; write the function description in the doc comment"));
        }
        self.tags(doc);
    }

    /// `@param` is not allowed anywhere. Other tags are warnings.
    fn tags(&mut self, doc: &DocBlock) {
        for tag in &doc.tags {
            if tag.value == "param" {
                self.error(tag.span, "describe each parameter in its own doc comment, right before it");
            } else {
                self.warning(tag.span, format!("unknown tag `@{}`; Rein supports no tags yet", tag.value));
            }
        }
    }

    /// A function takes one parameter at most. A scalar parameter has a doc comment and a valid type. A struct
    /// parameter names a struct and destructures every field of it.
    fn params(&mut self) {
        let f = self.f;
        if f.params.len() > 1 {
            let names: Vec<String> = f.params.iter().flat_map(written_names).collect();
            let span = f.params[1].span().to(f.params[f.params.len() - 1].span());
            self.error(span, format!("a function takes one parameter; put {} in a struct", and_list(&names)));
        }
        let scalars: Vec<&Input> = f
            .params
            .iter()
            .filter_map(|p| match p {
                Param::Scalar(i) => Some(i.as_ref()),
                Param::Struct(_) => None,
            })
            .collect();
        self.declarations(&scalars, "parameter");
        if let Some(p) = f.struct_param() {
            match &f.input_struct {
                Some(Err(msg)) => self.error(p.ty.name().span, msg.clone()),
                Some(Ok(s)) => self.destructure(p, s),
                None => {}
            }
        }
    }

    /// Doc comments, unique names and union members, for parameters or for the fields of a struct.
    /// `noun` is `parameter` or `field`.
    fn declarations(&mut self, inputs: &[&Input], noun: &str) {
        for (i, input) in inputs.iter().enumerate() {
            let name = &input.name.value;
            if inputs[..i].iter().any(|p| p.name.value == *name) {
                self.error(input.name.span, format!("duplicate {noun} `{name}`"));
            }
            self.literal_name(&input.name);
            if let Some(doc) = &input.doc {
                self.tags(doc);
            }
            if input.description.value.trim().is_empty() {
                self.error(
                    input.name.span,
                    format!("{noun} `{name}` needs a doc comment: /** question */ {name}: ..."),
                );
            }
            if let InputType::Choice(members) = &input.ty {
                if members.len() < 2 {
                    self.error(input.span, format!("union {noun} `{name}` needs at least 2 members"));
                }
                for (j, m) in members.iter().enumerate() {
                    if m.value.trim().is_empty() {
                        self.error(m.span, format!("empty member in union {noun} `{name}`"));
                    } else if members[..j].iter().any(|p| p.value == m.value) {
                        self.error(m.span, format!("duplicate member `{}` in union {noun} `{name}`", m.value));
                    }
                }
            }
        }
    }

    /// `{ a, b }: S` names only fields of `S`, each once, and every field of `S`.
    fn destructure(&mut self, p: &StructParam, s: &Struct) {
        let fields: Vec<&str> = s.fields.iter().map(|f| f.name.value.as_str()).collect();
        for (i, n) in p.fields.iter().enumerate() {
            if !fields.contains(&n.value.as_str()) {
                self.error(n.span, format!("`{}` is not a field of `{}`; fields are {}", n.value, s.name.value, fields.join(", ")));
            } else if p.fields[..i].iter().any(|o| o.value == n.value) {
                self.error(n.span, format!("`{}` is destructured twice", n.value));
            }
        }
        for field in &fields {
            if !p.fields.iter().any(|n| n.value == *field) {
                self.error(p.span, format!("destructure every field of `{}`; missing: `{field}`", s.name.value));
            }
        }
    }

    /// The fields of one `interface`.
    fn fields(&mut self, s: &Struct) {
        let fields: Vec<&Input> = s.fields.iter().collect();
        self.declarations(&fields, "field");
    }

    /// The `interface`s of a function file. Each one is an inline input struct: it is not exported, and the
    /// function's struct parameter names it.
    fn structs(&mut self) {
        let f = self.f;
        let answers = f.answer_struct_refs().into_iter().map(|(_, r)| r);
        let used: Vec<String> = f
            .struct_param()
            .map(|p| p.ty.clone())
            .into_iter()
            .chain(answers)
            .filter_map(|r| match r {
                StructRef::Local(n) => Some(n.value),
                StructRef::Ref(_) => None,
            })
            .collect();
        let answer_structs: Vec<String> = f
            .answer_struct_refs()
            .into_iter()
            .filter_map(|(_, r)| match r {
                StructRef::Local(n) => Some(n.value),
                StructRef::Ref(_) => None,
            })
            .collect();
        for s in &f.structs {
            if answer_structs.contains(&s.name.value) {
                for field in s.fields.iter().filter(|field| field.default.is_some()) {
                    self.error(field.name.span, format!("`{}` is a field of an answer, which has no default; only a function input does", field.name.value));
                }
            }
            if s.export.is_some() {
                self.error(
                    s.name.span,
                    format!("input struct `{}` cannot be exported; to share it, move it to its own `.struct.rein` file", s.name.value),
                );
            }
            if !used.contains(&s.name.value) {
                self.warning(
                    s.name.span,
                    format!("unused struct `{}`; an inline struct is the input of the function in its file", s.name.value),
                );
            }
            self.fields(s);
        }
    }

    /// A `.struct.rein` file holds one `export default interface`, with a doc comment, and nothing else.
    fn struct_file(&mut self, stem: &str) {
        let f = self.f;
        if !valid_name(stem) {
            self.error(
                Span::default(),
                format!(
                    "invalid struct file name `{stem}.struct.rein`; each `/` part must match [A-Za-z_][A-Za-z0-9_]* and must not be a keyword"
                ),
            );
        }
        if let Some(name) = &f.name {
            self.error(name.span, format!("{STRUCT_FILE_ONLY}; move the function to its own `.rein` file"));
        }
        let mut exported = false;
        for s in &f.structs {
            if !s.default || exported {
                self.error(s.name.span, STRUCT_FILE_ONLY);
            } else {
                exported = true;
                let name = &s.name.value;
                match &s.doc {
                    Some(doc) if !doc.description.value.trim().is_empty() => self.tags(doc),
                    Some(doc) => {
                        self.error(doc.span, format!("empty description on struct `{name}`; write what it holds in the doc comment"))
                    }
                    None => self.error(
                        s.name.span,
                        format!("missing doc comment on struct `{name}`; put /** description */ right before `export default interface`"),
                    ),
                }
            }
            self.fields(s);
        }
    }

    /// A template: every parameter is `string` and the body is `lit`, so each parameter must be used in it.
    fn template(&mut self, lit: &TemplateLit) {
        let f = self.f;
        let mut used = BTreeSet::new();
        for piece in &lit.pieces {
            if let Piece::Name(n) = piece {
                used.insert(n.value.clone());
                if f.input(&n.value).is_none() {
                    self.unknown(n);
                }
            }
        }
        for input in &f.inputs {
            if !used.contains(&input.name.value) {
                let name = &input.name.value;
                self.error(input.name.span, format!("template parameter `{name}` is not used; add ${{{name}}} to the template"));
            }
        }
    }

    fn unused_params(&mut self) {
        let f = self.f;
        for input in &f.inputs {
            if !self.used.contains(&input.name.value) {
                self.warning(input.name.span, format!("unused parameter `{}`", input.name.value));
            }
        }
    }

    /// A `const` that no later condition uses is a warning.
    fn unused_consts(&mut self) {
        let mut unused = Vec::new();
        crate::ast::walk_stmts(&self.f.body, &mut |s| {
            if let Stmt::Const { value, .. } = s {
                if !self.used.contains(&value.name.value) {
                    unused.push((value.name.span, value.name.value.clone()));
                }
            }
        });
        for (span, name) in unused {
            self.warning(span, format!("unused const `{name}`"));
        }
    }

    /// A block has no code after a terminating statement, such as a `return` or an exhaustive `switch`.
    fn block(&mut self, stmts: &[Stmt]) {
        let (answers_mark, pending_mark) = (self.answers.len(), self.pending.len());
        self.pending.extend(stmts.iter().filter_map(|s| match s {
            Stmt::Request { response, .. } => Some(response.name.value.clone()),
            Stmt::Const { value, .. } => Some(value.name.value.clone()),
            _ => None,
        }));
        if let Some(i) = stmts.iter().position(|s| stmt_terminates(self.f, s)) {
            if let Some(next) = stmts.get(i + 1) {
                self.error(next.span(), "unreachable statement");
            }
        }
        for s in stmts {
            self.stmt(s);
        }
        self.answers.truncate(answers_mark);
        self.pending.truncate(pending_mark);
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::If { cond, then, .. } => {
                self.operands(cond);
                self.expr(cond);
                self.block(then);
                if !terminates_block(self.f, then) {
                    self.error(s.span(), "every `if` block must end in a return");
                }
            }
            Stmt::Switch { subject, cases, .. } => {
                self.switch(subject, cases);
            }
            Stmt::Request { response, awaited, .. } => {
                let name = response.name.value.as_str();
                if !self.f.is_async {
                    self.error(s.span(), "`await` needs `export default async function`");
                }
                if response.description.value.trim().is_empty() {
                    self.error(
                        response.name.span,
                        format!("const `{name}` needs a doc comment: /** question */ const {name}: ..."),
                    );
                }
                match &response.ty {
                    InputType::Text => self.error(
                        response.name.span,
                        "a `string` answer is not allowed; answer a struct with a `string` field",
                    ),
                    InputType::Struct(r) => match self.f.answer_struct(name) {
                        Some(Err(msg)) => self.error(r.name().span, msg.clone()),
                        Some(Ok(st)) if st.fields.iter().any(|f| f.ty == InputType::Callback) => {
                            self.error(r.name().span, CALLBACK_ANSWER);
                        }
                        _ => {}
                    },
                    InputType::Callback => self.error(response.name.span, CALLBACK_ANSWER),
                    InputType::Format(f) => self.error(
                        response.name.span,
                        format!(
                            "a value of type `{name}` is not allowed as an answer; answer a struct with a field of type `{name}`",
                            name = f.name(),
                        ),
                    ),
                    InputType::Bool | InputType::Choice(_) => {}
                }
                if self.f.input(name).is_some() || self.names.contains(name) {
                    self.error(response.name.span, format!("duplicate name `{name}`"));
                }
                self.literal_name(&response.name);
                self.names.insert(name.to_string());
                match awaited {
                    Awaited::Request { arg, .. } => self.value(arg),
                    Awaited::Call(target) => self.awaited_call(target),
                }
                self.answers.push((**response).clone());
            }
            Stmt::Const { value, cond, .. } => {
                let name = value.name.value.as_str();
                if self.f.input(name).is_some() {
                    self.error(
                        value.name.span,
                        format!("`{name}` shadows a parameter; pick another name"),
                    );
                } else if self.names.contains(name) {
                    self.error(value.name.span, format!("duplicate name `{name}`"));
                }
                self.literal_name(&value.name);
                self.names.insert(name.to_string());
                if let Some(doc) = &value.doc {
                    self.tags(doc);
                }
                self.operands(cond);
                self.expr(cond);
                self.answers.push((**value).clone());
            }
            Stmt::Return(r) => match &r.value {
                ReturnValue::Text(_) => {}
                ReturnValue::Ref(reference) => self.returned_ref(reference),
                ReturnValue::Template(lit) => self.template_names(lit),
                ReturnValue::Call(call) => self.call(call, true),
                ReturnValue::Callback(name) => {
                    self.used.insert(name.value.clone());
                    match self.lookup(&name.value) {
                        Some(InputType::Callback) => {}
                        None => self.unknown(name),
                        Some(_) => self.error(
                            name.span,
                            format!("`{}` is not a callback; only a callback (`@`) parameter is returned by name", name.value),
                        ),
                    }
                }
            },
        }
    }

    /// `await @ref` or `await @ref(args)`: a call with return. The target is a function, with the argument rules
    /// of a hand-off. A template gives text, not a run, so it cannot be awaited.
    fn awaited_call(&mut self, target: &ReturnValue) {
        let (key, span) = match target {
            ReturnValue::Ref(r) => (r.value.as_str(), r.span),
            ReturnValue::Call(call) => (call.callee.key(), call.callee.span()),
            ReturnValue::Text(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => return,
        };
        if let Ok(Kind::Template { .. }) = (self.resolve)(key) {
            let written = self.f.written(key);
            self.error(span, format!("`{written}` is a template; only a function can be awaited"));
            return;
        }
        match target {
            ReturnValue::Ref(r) => self.returned_ref(r),
            ReturnValue::Call(call) => self.call(call, true),
            ReturnValue::Text(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => {}
        }
    }

    /// A `return` of a reference. It must name a function, not a template. A function with parameters needs
    /// all of them as arguments, so a bare reference to it is an error.
    fn returned_ref(&mut self, reference: &Spanned<String>) {
        let path = reference.value.as_str();
        match (self.resolve)(path) {
            Err(msg) => self.error(reference.span, msg),
            Ok(Kind::Template { .. }) => {
                let written = self.f.written(path);
                // A named import is called by its local name; an `@` reference by the last segment of its path.
                let call = if written.starts_with('@') { path.rsplit('/').next().unwrap_or(path) } else { &written };
                self.error(reference.span, format!("`{written}` is a template; import it, then call it with arguments, like `{call}(...)`"));
            }
            Ok(Kind::Function { params, optional }) if !params.is_empty() => {
                let required: Vec<(String, InputType)> = params.into_iter().filter(|(n, _)| !optional.contains(n)).collect();
                if required.is_empty() {
                    return;
                }
                let strings = required.iter().any(|(_, t)| t.is_passed());
                let names: Vec<String> = required.into_iter().map(|(n, _)| n).collect();
                let written = self.f.written(path);
                let message = format!("`{written}` takes {}, got 0; pass {}", count_args(names.len()), and_list(&names));
                let severity = if strings { Severity::Error } else { MISSING_TYPED_ARG };
                self.out.push(Diagnostic { severity, span: reference.span, message, code: None });
            }
            Ok(Kind::Function { .. } | Kind::Request) => {}
        }
    }

    /// A call. A call of a template expands to text. A `return` of a call to a function is a hand-off that
    /// passes every parameter. Elsewhere, only a template can be called.
    fn call(&mut self, call: &Call, hand_off: bool) {
        let mut typed = Vec::new();
        let mut function = false;
        match &call.callee {
            Callee::Ref(path) => match (self.resolve)(&path.value) {
                Err(msg) => self.error(path.span, msg),
                Ok(Kind::Function { .. }) if !hand_off => {
                    self.error(path.span, "A hand-off cannot be an argument of a call.");
                }
                Ok(Kind::Function { params, .. }) if params.is_empty() => {
                    function = true;
                    self.error(call.span, format!("`{}` takes no arguments; return it without a call", self.f.written(&path.value)));
                }
                Ok(Kind::Function { params, optional }) => {
                    function = true;
                    self.arguments(call, &params, &optional, &self.f.written(&path.value));
                    typed = params;
                }
                Ok(Kind::Template { params, optional }) => {
                    self.arguments(call, &texts(params), &optional, &self.f.written(&path.value));
                }
                Ok(Kind::Request) => {}
            },
            Callee::Std(name) => match stdlib::item(&name.value) {
                Err(msg) => self.error(name.span, msg),
                Ok(Binding::Request) => {
                    self.error(name.span, "`request` is not a template; use `await request(...)`");
                }
                Ok(Binding::Template { function, .. }) => {
                    let params: Vec<String> = function.inputs.iter().map(|i| i.name.value.clone()).collect();
                    self.arguments(call, &texts(params), &[], &name.value);
                }
                // Std names are templates or `request`, never functions.
                Ok(Binding::Function(_)) => {}
            },
        }
        for (i, arg) in call.args.iter().enumerate() {
            // A positional argument already has its error; check its value against the parameter at its place.
            let param = match &arg.name {
                Some(n) => typed.iter().find(|(p, _)| *p == n.value),
                // After a named argument, a position says nothing about the parameter.
                None => typed.get(i).filter(|_| call.args[..i].iter().all(|a| a.name.is_none())),
            };
            match param {
                Some((p, InputType::Callback)) => self.callback_arg(&arg.value, p),
                Some((p, ty)) if !ty.is_text() => self.typed_arg(&arg.value, p, ty, &self.f.written(call.callee.key())),
                // An unbound argument of a function already has its error.
                None if function => self.unbound_value(&arg.value),
                _ => self.value(&arg.value),
            }
        }
    }

    /// `true` and `false` are the `boolean` literals of an argument, so no parameter, field or answer has them as
    /// its name.
    fn literal_name(&mut self, name: &Spanned<String>) {
        if is_boolean_literal(&name.value) {
            self.error(name.span, BooleanLiteralName(&name.value).to_string());
        }
    }

    /// The argument for the `boolean` or union parameter `param` of `target`: a bare name of a parameter or an
    /// answer of the caller, of the same type, or a literal: `true` or `false`, or a quoted member of the union.
    /// A union name fits when each of its members is a member of `ty`.
    fn typed_arg(&mut self, v: &Value, param: &str, ty: &InputType, target: &str) {
        let want = ty.ts_type();
        let members = |m: &[Spanned<String>], value: &str| m.iter().any(|w| w.value == value);
        let wrong = format!(
            "`{param}` of `{target}` is `{want}`; pass a parameter or an answer of that type, like `{param}={param}`, or a literal: `true`/`false` for a boolean, a quoted member for a union"
        );
        let name = match (v, ty) {
            (Value::Str(s), InputType::Choice(m)) if members(m, &s.value) => return self.literals.push(s.span),
            (Value::Str(s), InputType::Choice(m)) => {
                self.literals.push(s.span);
                let msg = format!("`{}` is not a member of `{param}` of `{target}`; members are {}", s.value, members_text(m));
                return self.error(s.span, msg);
            }
            (Value::Name(name), _) => name,
            _ => {
                // The wrong-type error covers a quoted string here, so it gets no second `TEXT_QUOTES` error.
                if let Value::Str(s) = v {
                    self.literals.push(s.span);
                }
                return self.error(v.span(), wrong);
            }
        };
        self.used.insert(name.value.clone());
        let have = match (self.lookup(&name.value), ty) {
            (None, InputType::Bool) if is_boolean_literal(&name.value) => return,
            // A boolean literal for a union is the wrong type, not an unknown name.
            (None, _) if is_boolean_literal(&name.value) => return self.error(name.span, wrong),
            (None, _) => return self.unknown(name),
            (Some(InputType::Bool), InputType::Bool) => return,
            (Some(InputType::Choice(have)), InputType::Choice(m)) => {
                let extra: Vec<Spanned<String>> = have.into_iter().filter(|h| !members(m, &h.value)).collect();
                if extra.is_empty() {
                    return;
                }
                let msg = format!(
                    "`{}` can be {}, which `{param}` of `{target}` does not have; its members are {}",
                    name.value,
                    members_text(&extra),
                    members_text(m)
                );
                return self.error(name.span, msg);
            }
            (Some(have), _) => have.ts_type(),
        };
        self.error(name.span, format!("`{}` is `{have}`, but `{param}` of `{target}` is `{want}`", name.value));
    }

    /// The arguments of a call bind by name. Each one is `name=value`, its name is a parameter, and no name
    /// repeats. Every parameter is given, by name or by its place in a positional argument. `params` holds each
    /// parameter with its type; a missing `boolean` or union one is a [`MISSING_TYPED_ARG`].
    fn arguments(&mut self, call: &Call, params: &[(String, InputType)], optional: &[String], target: &str) {
        let list = params.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>().join(", ");
        let mut given: BTreeSet<&str> = BTreeSet::new();
        for (i, arg) in call.args.iter().enumerate() {
            let Some(name) = &arg.name else {
                match params.get(i).map(|(p, _)| p) {
                    Some(p) => self.error(arg.span, format!("missing argument `{p}` in call to `{target}`; write `{p}=value`")),
                    None => self.error(arg.span, format!("unexpected argument in call to `{target}`; parameters are {list}")),
                }
                continue;
            };
            if !params.iter().any(|(p, _)| *p == name.value) {
                self.error(name.span, format!("`{}` is not a parameter of `{target}`; parameters are {list}", name.value));
            } else if !given.insert(name.value.as_str()) {
                self.error(name.span, format!("`{}` is given twice in call to `{target}`; give each name once", name.value));
            }
        }
        for (i, (p, ty)) in params.iter().enumerate() {
            let positional = call.args.get(i).is_some_and(|a| a.name.is_none());
            if !given.contains(p.as_str()) && !positional && !optional.contains(p) {
                let severity = if ty.is_passed() { Severity::Error } else { MISSING_TYPED_ARG };
                let message = format!("missing argument `{p}` in call to `{target}`; write `{p}=value`");
                self.out.push(Diagnostic { severity, span: call.span, message, code: None });
            }
        }
    }

    /// Every `${name}` in a template literal must be a union parameter, not a boolean.
    fn template_names(&mut self, lit: &TemplateLit) {
        for piece in &lit.pieces {
            if let Piece::Name(n) = piece {
                self.used.insert(n.value.clone());
                match self.lookup(&n.value) {
                    None => self.unknown(n),
                    Some(InputType::Bool) => self.error(
                        n.span,
                        format!("boolean parameter `{}` cannot be interpolated; only union parameters can go in a template", n.value),
                    ),
                    Some(InputType::Struct(_)) => self.error(n.span, struct_in_use(&n.value)),
                    Some(InputType::Callback) => self.error(n.span, callback_in_use(&n.value)),
                    Some(_) => {}
                }
            }
        }
    }

    /// A condition with more than 2 operands is a warning. An operand is a parameter or a comparison; `!` adds none.
    fn operands(&mut self, cond: &Expr) {
        let n = operand_count(cond);
        if n > MAX_OPERANDS {
            self.warning(
                cond.span(),
                format!(
                    "this condition has {n} operands; the limit is {MAX_OPERANDS}. Name a part of it with a const, like `const can_start = ready && !blocked;`"
                ),
            );
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Var(v) => {
                self.used.insert(v.value.clone());
                match self.lookup(&v.value) {
                    None => self.unknown(v),
                    Some(InputType::Choice(_)) => {
                        let n = &v.value;
                        self.error(
                            v.span,
                            format!("union parameter `{n}` needs a comparison, like `{n} === \"...\"`"),
                        );
                    }
                    Some(ty @ (InputType::Text | InputType::Format(_))) => self.error(v.span, string_in_condition(&v.value, &ty)),
                    Some(InputType::Struct(_)) => self.error(v.span, struct_in_use(&v.value)),
                    Some(InputType::Callback) => self.error(v.span, callback_in_use(&v.value)),
                    Some(InputType::Bool) => {}
                }
            }
            Expr::Compare { var, value, .. } => {
                self.used.insert(var.value.clone());
                let n = var.value.as_str();
                match self.lookup(n) {
                    None => self.unknown(var),
                    Some(InputType::Bool) => self.error(
                        var.span,
                        format!("boolean parameter `{n}` cannot be compared; use `if ({n})` or `if (!{n})`"),
                    ),
                    Some(InputType::Choice(members)) => self.check_member(n, value, &members),
                    Some(ty @ (InputType::Text | InputType::Format(_))) => self.error(var.span, string_in_condition(n, &ty)),
                    Some(InputType::Struct(_)) => self.error(var.span, struct_in_use(n)),
                    Some(InputType::Callback) => self.error(var.span, callback_in_use(n)),
                }
            }
            Expr::Not(inner, _) => self.expr(inner),
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.expr(a);
                self.expr(b);
            }
        }
    }

    fn check_member(&mut self, param: &str, value: &Spanned<String>, members: &[Spanned<String>]) {
        if !members.iter().any(|m| m.value == value.value) {
            let list = members_text(members);
            self.error(
                value.span,
                format!("`{}` is not a member of `{param}`; members are {list}", value.value),
            );
        }
    }

    fn switch(&mut self, subject: &Spanned<String>, cases: &[Case]) {
        self.used.insert(subject.value.clone());
        let n = subject.value.as_str();
        match self.lookup(n) {
            None => self.unknown(subject),
            Some(InputType::Bool) => self.error(
                subject.span,
                format!("boolean parameter `{n}` cannot be used in a switch; use `if ({n})` or `if (!{n})`"),
            ),
            Some(ty @ (InputType::Text | InputType::Format(_))) => self.error(subject.span, string_in_condition(n, &ty)),
            Some(InputType::Struct(_)) => self.error(subject.span, struct_in_use(n)),
            Some(InputType::Callback) => self.error(subject.span, callback_in_use(n)),
            Some(InputType::Choice(members)) => {
                let mut seen: Vec<&str> = Vec::new();
                for c in cases {
                    for v in &c.values {
                        self.check_member(n, v, &members);
                        if seen.contains(&v.value.as_str()) {
                            self.error(v.span, format!("duplicate case `{}`", v.value));
                        }
                        seen.push(&v.value);
                    }
                }
            }
        }
        for c in cases {
            self.block(&c.body);
            if !terminates_block(self.f, &c.body) {
                let at = c.values.first().map_or(subject.span, |v| v.span);
                self.error(at, "case falls through; end it with return");
            }
        }
        let missing = missing_members(self.f, n, cases);
        if !missing.is_empty() && self.lookup(n).is_some() {
            let list = members_text(&missing.into_iter().cloned().collect::<Vec<_>>());
            self.error(
                subject.span,
                format!("switch on `{n}` needs a case for every member; missing: {list}"),
            );
        }
    }
}

#[cfg(test)]
#[path = "check_tests.rs"]
mod tests;

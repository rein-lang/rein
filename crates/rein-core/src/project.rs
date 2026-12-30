//! A project: every `*.rein` file under a root directory, keyed by function name.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::{
    is_struct, walk_stmts, Arg, Awaited, Binding, Callee, Expr, Function, Import, Input, InputType,
    Piece, ReturnValue, Spanned, Stmt, Struct, StructRef, Value, STRUCT_SUFFIX,
};
use crate::check::{check_function, check_if_blank_lines, check_length, check_line_length, Kind};
use crate::diagnostic::{Diagnostic, Span, MISSING_EXPORT_CODE};
use crate::flows::Flow;
use crate::import_error::ImportTypeError;
use crate::imports::{path_error, program_type_path};
use crate::parser::parse_file;
use crate::program_error::ProgramError;
use crate::schema_types::{FormatType, UserSchema, SCHEMA_FILE_EXT, SCHEMA_SUFFIX};

/// A schema import, by its file and path, and what it loads.
type SchemaBinding = ((String, String), Result<Arc<UserSchema>, ImportTypeError>);

/// A struct parameter (no answer name) or struct answer of a file, and the struct it names.
type StructBinding = (String, Option<String>, Result<Struct, ImportTypeError>);

/// The schemas of other programs that one link has loaded, by program and import path. Each is read from disk once.
type ProgramSchemas = BTreeMap<(String, String), Result<Arc<UserSchema>, ImportTypeError>>;

/// The function every project starts from. It is `main.rein` at the project root.
pub const ENTRY: &str = "main";

/// The file that marks a flow root. Same name as [`flows::MAIN_FILE`].
const MAIN_FILE: &str = crate::flows::MAIN_FILE;

/// The most branches of logic one program may have. More means it has more than one responsibility.
/// No `rein.json` setting raises it.
pub const MAX_PROGRAM_BRANCHES: usize = 20;

pub struct SourceFile {
    pub path: PathBuf,
    pub text: String,
    pub function: Function,
    pub parse_diagnostics: Vec<Diagnostic>,
}

/// Gives the installed program called by name, as the scopes resolve it, or why there is none.
pub type FindProgram = dyn Fn(&str) -> Result<Flow, String>;

/// Another installed program that this project hands off to, with the entry function a hand-off starts at.
pub struct Linked {
    pub project: Box<Project>,
    pub entry: String,
    /// The program as the scopes found it: its folder, scope and version.
    pub flow: Flow,
}

pub struct Project {
    pub root: PathBuf,
    /// The programs named by `@program` references or by type imports, such as `review-handler/findings.schema`, by
    /// name. Filled by [`Project::link_programs`]. A name that did not load holds the reason. A reference reaches only
    /// a program's entry: `@name` or `@name/<entry>`.
    pub programs: BTreeMap<String, Result<Linked, ImportTypeError>>,
    /// The programs this package declares in its `package.json`, or `None` when it has none. A `@program` hand-off
    /// resolves only when the program that writes it declares that program.
    dependencies: Option<crate::dependencies::Dependencies>,
    /// Key = function name.
    pub files: BTreeMap<String, SourceFile>,
    /// The most lines a function may have: `maxFunctionLines` in `rein.json`, else the default.
    pub max_function_lines: u64,
    /// The most characters a line may hold: `maxLineLength` in `rein.json`, else the default.
    pub max_line_length: u64,
    /// Errors in `rein.json`. They apply to every file of the project.
    manifest_diagnostics: Vec<Diagnostic>,
    /// The entry function: `entry` in `rein.json` without `.rein`, else [`ENTRY`].
    entry: String,
    /// Each schema import, by the function that holds it and its path. Filled when the project loads.
    schemas: BTreeMap<(String, String), Result<Arc<UserSchema>, String>>,
}

/// The `rein.json` field that sets the line limit of a function.
const MAX_LINES_FIELD: &str = "maxFunctionLines";

/// The `rein.json` field that sets the most characters a line may hold.
const MAX_LINE_LENGTH_FIELD: &str = "maxLineLength";

/// The limits from `root/rein.json`: the function line limit, the line length limit, and an error for each field
/// that is not a positive integer. A missing or unreadable manifest, or one that is not JSON, gives the defaults,
/// as the program reader does.
fn read_limits(root: &Path) -> (u64, u64, Vec<Diagnostic>) {
    let manifest = fs::read_to_string(root.join(crate::flows::MANIFEST))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let mut errors = Vec::new();
    let mut limit = |field: &str, default: u64| {
        let Some(v) = manifest.as_ref().and_then(|m| m.get(field)) else { return default };
        v.as_u64().filter(|n| *n > 0).unwrap_or_else(|| {
            errors.push(Diagnostic::error(
                Span::default(),
                format!("`{field}` in {} must be a positive integer, such as {default}; found {v}", crate::flows::MANIFEST),
            ));
            default
        })
    };
    let lines = limit(MAX_LINES_FIELD, crate::check::DEFAULT_MAX_FUNCTION_LINES);
    let length = limit(MAX_LINE_LENGTH_FIELD, crate::check::DEFAULT_MAX_LINE_LENGTH);
    (lines, length, errors)
}

/// The entry function of the program at `root`: `entry` in `rein.json` without `.rein`, else [`ENTRY`].
fn read_entry(root: &Path) -> String {
    fs::read_to_string(root.join(crate::flows::MANIFEST))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|m| Some(crate::flows::entry_name(m.get("entry")?.as_str()?)))
        .unwrap_or_else(|| ENTRY.to_string())
}

impl Project {
    /// Nearest ancestor of `start` (or its parent, if `start` is a file) that
    /// holds a `main.rein`. A flow folder in `rein/<flow>/` is such a directory. Falls back to the start directory.
    /// The walk uses the absolute path, not the symlink target, so a linked file belongs to the
    /// project that holds the link.
    pub fn find_root(start: &Path) -> PathBuf {
        let start = std::path::absolute(start).unwrap_or_else(|_| start.to_path_buf());
        let base = if start.is_file() {
            start.parent().unwrap_or(start.as_path()).to_path_buf()
        } else {
            start
        };
        base.ancestors()
            .find(|d| d.join(MAIN_FILE).is_file())
            .map_or_else(|| base.clone(), Path::to_path_buf)
    }

    /// Reads every `*.rein` file under `root`. Skips hidden dirs, `target/` and `node_modules/`.
    /// Follows symlinks. A file that cannot be read is kept with an error diagnostic.
    pub fn load(root: &Path) -> io::Result<Self> {
        Self::load_with(root, &[])
    }

    /// [`Project::load`], with `open` texts replacing the files on disk. The language server passes its open buffers.
    pub fn load_with(root: &Path, open: &[(PathBuf, String)]) -> io::Result<Self> {
        let mut sources = Vec::new();
        collect(root, &mut sources, &mut BTreeSet::new())?;
        // The root is canonicalized once for all open buffers, not once per buffer.
        let canonical = fs::canonicalize(root).ok();
        // A later pair for the same name replaces the disk copy, as `build` keeps the last one.
        sources.extend(open.iter().filter_map(|(path, text)| {
            Some((Self::loaded_under(root, canonical.as_deref(), path)?, Ok(text.clone())))
        }));
        Ok(Self::build(root.to_path_buf(), sources))
    }

    /// The path that the loader gives the file at `path` under `root`, or `None` when the loader would not load that
    /// file. `path` may name the file through a symlink, as a program folder reached through one does, so it is
    /// matched against the canonical root and returned under `root` as the disk walk spells it. A file in a folder
    /// the loader skips, or in a nested flow, is not loaded.
    pub fn loaded_path(root: &Path, path: &Path) -> Option<PathBuf> {
        let canonical = if path.starts_with(root) { None } else { fs::canonicalize(root).ok() };
        Self::loaded_under(root, canonical.as_deref(), path)
    }

    /// [`Project::loaded_path`] with the canonical form of `root` given by the caller, when `path` needs it.
    fn loaded_under(root: &Path, canonical: Option<&Path>, path: &Path) -> Option<PathBuf> {
        let spelled = if path.starts_with(root) {
            path.to_path_buf()
        } else {
            root.join(path.strip_prefix(canonical?).ok()?)
        };
        let rel = spelled.strip_prefix(root).ok()?;
        for dir in rel.ancestors().skip(1).take_while(|d| !d.as_os_str().is_empty()) {
            if skips_folder(&root.join(dir), dir.file_name()?.to_str()?) {
                return None;
            }
        }
        Some(spelled)
    }

    /// Builds a project from (path, text) pairs. The LSP uses this to overlay open buffers.
    /// Files outside `root` are ignored. A later pair for the same name replaces an earlier one.
    pub fn from_sources(root: PathBuf, sources: Vec<(PathBuf, String)>) -> Self {
        Self::build(root, sources.into_iter().map(|(p, t)| (p, Ok(t))).collect())
    }

    fn build(root: PathBuf, sources: Vec<(PathBuf, io::Result<String>)>) -> Self {
        let mut files = BTreeMap::new();
        for (path, read) in sources {
            let Some(name) = name_under(&root, &path) else { continue };
            let (text, function, parse_diagnostics) = match read {
                Ok(text) => {
                    let (function, parse_diagnostics) = parse_file(&text, is_struct(&name));
                    (text, function, parse_diagnostics)
                }
                Err(e) => (
                    String::new(),
                    Function::default(),
                    vec![Diagnostic::error(Span::default(), format!("cannot read file: {e}"))],
                ),
            };
            files.insert(name, SourceFile { path, text, function, parse_diagnostics });
        }
        let (max_function_lines, max_line_length, manifest_diagnostics) = read_limits(&root);
        let entry = read_entry(&root);
        let dependencies = crate::dependencies::read(&root);
        let mut project = Self {
            root,
            files,
            programs: BTreeMap::new(),
            dependencies,
            max_function_lines,
            max_line_length,
            manifest_diagnostics,
            entry,
            schemas: BTreeMap::new(),
        };
        project.bind_schemas();
        project.bind_structs();
        project
    }

    /// Loads each schema import of this project that names a file of this project: the `.schema.json` file that its
    /// import path names. A schema of another program is stored here as its error, `NotLinked` or `NotDependency`,
    /// until [`Project::bind_program_types`] replaces it once the programs are linked.
    /// This and that bind are the only places that read a schema file. A relative import is read once for each
    /// importing file, not once per project, so two files that import the same schema each read it. Each schema type
    /// gets what its import loaded, so a check later in the run never reads the disk again.
    fn bind_schemas(&mut self) {
        let mut cache = ProgramSchemas::new();
        let mut loaded = Vec::new();
        for (name, sf) in &self.files {
            for import in sf.function.imports.iter().filter(|i| i.is_schema()) {
                let schema = self.import_schema(self, name, &import.path.value, &mut cache);
                loaded.push(((name.clone(), import.path.value.clone()), schema));
            }
        }
        self.schemas.extend(loaded);
        let (schemas, files) = (&self.schemas, &mut self.files);
        for (name, sf) in files.iter_mut() {
            sf.function.for_each_input_mut(&mut |input| {
                if let InputType::Format(FormatType::Schema(r)) = &mut input.ty {
                    let key = (name.clone(), r.path.clone());
                    r.loaded = Some(
                        schemas
                            .get(&key)
                            .cloned()
                            .unwrap_or_else(|| Err(format!("cannot find schema `{}`", r.path))),
                    );
                }
            });
        }
    }

    /// Binds each `{ ... }: @./name` parameter to the `export default interface` of `name.struct.rein`.
    fn bind_structs(&mut self) {
        // `(file, answer name or None for the parameter, struct)`.
        let mut found: Vec<(String, Option<String>, Result<Struct, String>)> = Vec::new();
        for (name, sf) in &self.files {
            let f = &sf.function;
            let param = f.struct_param().map(|p| (None, p.ty.clone()));
            let answers = f.answer_struct_refs().into_iter().map(|(a, r)| (Some(a), r));
            for (answer, r) in param.into_iter().chain(answers) {
                if let StructRef::Ref(r) = &r {
                    // A struct of another program binds after the link, in `bind_program_types`, through the root project.
                    if program_type_path(&r.value).is_some() {
                        continue;
                    }
                    // A named import of the struct names the import form in its error. A `@` reference keeps its text.
                    let named = f.imports.iter().find(|i| i.is_struct() && i.reference() == r.value);
                    let bound = match named {
                        Some(import) => self.imported_struct(name, import).map_err(|e| e.to_string()),
                        None => self.struct_for(name, &r.value),
                    };
                    found.push((name.clone(), answer, bound.map(|(_, s)| s.clone())));
                }
            }
        }
        for (name, answer, s) in found {
            if let Some(sf) = self.files.get_mut(&name) {
                match answer {
                    None => sf.function.bind_struct(s),
                    Some(a) => sf.function.bind_answer_struct(&a, s),
                }
            }
        }
    }

    /// The schema type that the import path `path`, written in `from`, names: the `.schema.json` file of that path.
    /// It reads the schemas that [`Project::bind_schemas`] loaded when the project loaded, and never the disk. A
    /// `from` that is not a file of this project, or a path it does not import, has no schema.
    pub fn schema_for(&self, from: &str, path: &str) -> Result<Arc<UserSchema>, String> {
        self.schemas
            .get(&(from.to_string(), path.to_string()))
            .cloned()
            .unwrap_or_else(|| Err(format!("cannot find schema `{path}`")))
    }

    /// The project path of the schema file that the import path `path`, written in `from`, names, such as
    /// `ticket.schema`. Two import paths that name one file give the same key. Unlike [`Project::schema_for`], it
    /// reads no loaded schema, so it works for a path that has no schema.
    pub fn schema_key(&self, from: &str, path: &str) -> Result<String, String> {
        check_relative(path)?;
        resolve(from, path)
    }

    /// The struct that the parameter type `@<source>`, written in `from`, names: the `export default interface`
    /// of `<source>.struct.rein`. Returns the project path of that file, such as `ticket.struct`, and the struct.
    pub fn struct_for(&self, from: &str, source: &str) -> Result<(String, &Struct), String> {
        if let Some((program, rest)) = program_type_path(source) {
            let (file, s) = self.program_struct(from, program, rest).map_err(|e| e.to_string())?;
            return Ok((format!("@{program}/{file}"), s));
        }
        self.local_struct(from, source, source).map_err(|e| e.to_string())
    }

    /// The struct that the named import `import` of a local `.struct` path, written in `from`, names. A missing file
    /// names the import form. Any other error, such as a syntax error in that file, keeps its own reason.
    pub(crate) fn imported_struct(&self, from: &str, import: &Import) -> Result<(String, &Struct), StructError> {
        self.local_struct(from, import.reference(), import.reference()).map_err(|e| match e {
            StructError::Missing { .. } => {
                StructError::MissingImport { path: import.path.value.clone(), name: import.name.value.clone() }
            }
            other => other,
        })
    }

    /// The struct of the `.struct.rein` file that the local path `source`, written in `from`, names. `written` is the
    /// path as the user wrote it in messages. This is the only place that derives a struct file name.
    fn local_struct(&self, from: &str, source: &str, written: &str) -> Result<(String, &Struct), StructError> {
        let file = format!("{}{STRUCT_SUFFIX}", join(from, source).map_err(StructError::Invalid)?);
        let sf = self.files.get(&file).ok_or_else(|| StructError::Missing { source: written.into(), file: file.clone() })?;
        // The parse error of a file that ends with no export is no cause. Any other parse error is the cause.
        let s = sf.function.exported_struct().ok_or_else(|| StructError::NoExport {
            file: file.clone(),
            cause: sf.parse_diagnostics.first().filter(|d| d.code != Some(MISSING_EXPORT_CODE)).map(|d| d.message.clone()),
        })?;
        Ok((file, s))
    }

    /// The function files. A `.struct.rein` file holds a struct, so it is left out.
    pub fn functions(&self) -> impl Iterator<Item = (&String, &SourceFile)> {
        self.files.iter().filter(|(n, _)| !is_struct(n))
    }

    /// Function name for a path under the root. Invalid names are returned as-is.
    pub fn name_for(&self, path: &Path) -> Option<String> {
        name_under(&self.root, path)
    }

    /// A function by project path. `@program/path` is a function inside a linked program.
    pub fn get(&self, name: &str) -> Option<&SourceFile> {
        match name.strip_prefix('@') {
            Some(inner) => {
                let (program, path) = inner.split_once('/')?;
                self.linked(program)?.project.get(path)
            }
            None => self.files.get(name),
        }
    }

    /// Why the program that holds function `from` may not hand off to the program `key` names, or `None` when it may.
    /// `from` is a function of this project, or `@program/path` in a linked program. A program without a
    /// `package.json` may hand off to any program.
    fn undeclared(&self, from: &str, key: &str) -> Option<ImportTypeError> {
        let owner = self.holder(from).ok()?;
        owner.dependencies.as_ref()?.undeclared(key.split('/').next().unwrap_or(key))
    }

    /// The project that holds function `from`: this project, or the linked program that `@program/path` names.
    fn holder(&self, from: &str) -> Result<&Project, ImportTypeError> {
        let Some((program, _)) = from.strip_prefix('@').and_then(|f| f.split_once('/')) else { return Ok(self) };
        Ok(&self.linked_program(program)?.project)
    }

    /// The linked program `program`, or why there is none: a failed link keeps its reason, and a name that no
    /// link holds gets the `rein list` hint. Every lookup of a program goes through here.
    pub fn linked_program(&self, program: &str) -> Result<&Linked, ImportTypeError> {
        match self.programs.get(program) {
            Some(Ok(linked)) => Ok(linked),
            Some(Err(e)) => Err(e.clone()),
            None => Err(ImportTypeError::NotLinked(program.into())),
        }
    }

    fn linked(&self, program: &str) -> Option<&Linked> {
        self.programs.get(program)?.as_ref().ok()
    }

    /// Links the programs called `names`, then every program that those name, until none is new.
    /// `open` texts replace the files of each linked program on disk, as in [`Project::link_programs_with`].
    pub fn link_program_names(&mut self, names: BTreeSet<String>, find: &FindProgram, open: &[(PathBuf, String)]) {
        let mut queue: VecDeque<String> = names.into_iter().collect();
        while let Some(name) = queue.pop_front() {
            if self.programs.contains_key(&name) {
                continue;
            }
            let loaded = find(&name).map_err(ImportTypeError::Lookup).and_then(|flow| {
                let reason = |e: io::Error| ImportTypeError::LinkFailed { program: name.clone(), reason: format!("cannot read its files: {e}") };
                let project = Project::load_with(&flow.root, open).map_err(reason)?;
                Ok(Linked { project: Box::new(project), entry: flow.entry.clone(), flow })
            });
            if let Ok(linked) = &loaded {
                queue.extend(program_names(&linked.project.files));
            }
            self.programs.insert(name, loaded);
        }
        self.bind_program_types();
    }

    /// The project of the installed program `program` that a type import written in project `p` names, or why
    /// there is none. `self` holds the linked programs: it is the root project. The importer must declare the
    /// program in its `package.json`, as for a hand-off.
    fn type_owner<'a>(&'a self, p: &Project, program: &str) -> Result<&'a Project, ImportTypeError> {
        if let Some(e) = p.dependencies.as_ref().and_then(|d| d.undeclared(program)) {
            return Err(e);
        }
        Ok(&self.linked_program(program)?.project)
    }

    /// The schema that the import path `path`, written in function `from` of project `p`, names. A path such as
    /// `review-handler/findings.schema` reads the file in that program's root.
    fn import_schema(
        &self,
        p: &Project,
        from: &str,
        path: &str,
        cache: &mut ProgramSchemas,
    ) -> Result<Arc<UserSchema>, String> {
        let Some((program, rest)) = program_type_path(path) else {
            return load_schema(&p.root, from, path).map_err(|e| e.to_string());
        };
        self.program_schema(p, program, rest, cache).map_err(|e| e.to_string())
    }

    /// The schema of the type import `program/rest` that project `p` names. It reads the file in that program's root,
    /// unless `cache` already holds it: the link reads each such schema once.
    fn program_schema(
        &self,
        p: &Project,
        program: &str,
        rest: &str,
        cache: &mut ProgramSchemas,
    ) -> Result<Arc<UserSchema>, ImportTypeError> {
        let owner = self.type_owner(p, program)?;
        let key = (program.to_string(), rest.to_string());
        if let Some(loaded) = cache.get(&key) {
            return loaded.clone();
        }
        let loaded = load_schema(&owner.root, ENTRY, &format!("./{rest}")).map_err(|e| match e {
            SchemaError::Missing { .. } => ImportTypeError::MissingType { program: program.into(), path: format!("{program}/{rest}") },
            SchemaError::Invalid(reason) => ImportTypeError::SchemaLoad { program: program.into(), reason },
        });
        cache.insert(key, loaded.clone());
        loaded
    }

    /// The struct `@program/rest` that function `from` of this project names, and the file it is in, in the program.
    pub fn program_struct(&self, from: &str, program: &str, rest: &str) -> Result<(String, &Struct), ImportTypeError> {
        self.type_struct(self.holder(from)?, program, rest)
    }

    /// The shared struct `rest` (without `.struct`) of the installed program `program`, as project `p` imports it.
    fn type_struct<'a>(&'a self, p: &Project, program: &str, rest: &str) -> Result<(String, &'a Struct), ImportTypeError> {
        struct_of_owner(self.type_owner(p, program)?, program, rest)
    }

    /// Binds the type imports that name another program, such as `review-handler/findings.schema`, in each linked
    /// program and then in this project. They need the linked programs, so they bind after the link. One cache serves
    /// the whole link, so each program schema is read once, however many type imports name it.
    fn bind_program_types(&mut self) {
        let mut cache = ProgramSchemas::new();
        let mut names: Vec<Option<String>> = self.programs.keys().cloned().map(Some).collect();
        names.push(None);
        for name in names {
            let p = match &name {
                Some(n) => match self.linked(n) {
                    Some(l) => &*l.project,
                    None => continue,
                },
                None => &*self,
            };
            let (schemas, structs) = self.program_types(p, &mut cache);
            let p = match &name {
                Some(n) => match self.programs.get_mut(n) {
                    Some(Ok(l)) => &mut *l.project,
                    _ => continue,
                },
                None => &mut *self,
            };
            p.apply_program_types(schemas, structs);
        }
    }

    /// What each type import of project `p` that names another program resolves to: each schema import by its file
    /// and path, and each struct parameter or answer that is not bound yet. `cache` holds the schemas of the link.
    fn program_types(&self, p: &Project, cache: &mut ProgramSchemas) -> (Vec<SchemaBinding>, Vec<StructBinding>) {
        let (mut schemas, mut structs) = (Vec::new(), Vec::new());
        for (name, sf) in &p.files {
            let f = &sf.function;
            for import in f.imports.iter().filter(|i| i.is_schema()) {
                let Some((program, rest)) = program_type_path(&import.path.value) else { continue };
                let loaded = self.program_schema(p, program, rest, cache);
                schemas.push(((name.clone(), import.path.value.clone()), loaded));
            }
            let param = f.struct_param().map(|s| (None, s.ty.clone()));
            let answers = f.answer_struct_refs().into_iter().map(|(a, r)| (Some(a), r));
            for (answer, r) in param.into_iter().chain(answers) {
                let StructRef::Ref(r) = &r else { continue };
                let Some((program, rest)) = program_type_path(&r.value) else { continue };
                let bound = match &answer {
                    None => f.input_struct.as_ref(),
                    Some(a) => f.answer_struct(a),
                };
                if !matches!(bound, Some(Ok(_))) {
                    let found = self.type_owner(p, program).and_then(|owner| {
                        struct_of_owner(owner, program, rest).map(|(_, s)| self.copy_of(owner, s, cache))
                    });
                    structs.push((name.clone(), answer, found));
                }
            }
        }
        (schemas, structs)
    }

    /// A copy of struct `s` of project `owner`. The owner may not have bound its schema fields that name another
    /// program yet, so each of them binds here through the root. A schema that the link already loaded comes from
    /// `cache`, so copies that name one schema share its single load.
    fn copy_of(&self, owner: &Project, s: &Struct, cache: &mut ProgramSchemas) -> Struct {
        let mut copy = s.clone();
        for input in &mut copy.fields {
            if let InputType::Format(FormatType::Schema(r)) = &mut input.ty {
                if let Some((program, rest)) = program_type_path(&r.path) {
                    r.loaded = Some(self.program_schema(owner, program, rest, cache).map_err(|e| e.to_string()));
                }
            }
        }
        copy
    }

    /// Records what [`Project::program_types`] found. Only a schema type whose path names another program changes,
    /// so a field copied from a struct of another program keeps the schema that program loaded. A local struct copy
    /// is bound again from its file, which now holds the loaded schema, so a file that does not import the schema
    /// gets it too.
    fn apply_program_types(
        &mut self,
        schemas: Vec<SchemaBinding>,
        structs: Vec<StructBinding>,
    ) {
        self.schemas.extend(schemas.into_iter().map(|(key, loaded)| (key, loaded.map_err(|e| e.to_string()))));
        let (schemas, files) = (&self.schemas, &mut self.files);
        for (name, sf) in files.iter_mut() {
            sf.function.for_each_input_mut(&mut |input| {
                if let InputType::Format(FormatType::Schema(r)) = &mut input.ty {
                    if let Some(found) = program_type_path(&r.path).and(schemas.get(&(name.clone(), r.path.clone()))) {
                        r.loaded = Some(found.clone());
                    }
                }
            });
        }
        // Only a struct field typed by another program can have changed, so only then are the local copies bound again.
        let typed_by_program = self
            .files
            .values()
            .filter_map(|sf| sf.function.exported_struct())
            .flat_map(|s| &s.fields)
            .any(|i| matches!(&i.ty, InputType::Format(FormatType::Schema(r)) if program_type_path(&r.path).is_some()));
        if typed_by_program {
            self.bind_structs();
        }
        for (name, answer, s) in structs {
            let s = s.map_err(|e| e.to_string());
            if let Some(sf) = self.files.get_mut(&name) {
                match answer {
                    None => sf.function.bind_struct(s),
                    Some(a) => sf.function.bind_answer_struct(&a, s),
                }
            }
        }
    }

    /// Loads each program that a `@program` or `@program/function` names, and the programs those name, and so on.
    /// All of them sit here, at the top, so a hand-off from one program to the next resolves. `find` gives the root
    /// and entry of a program by name, as the scopes resolve it. The CLI passes it, because scopes live on the
    /// machine, not here.
    pub fn link_programs(&mut self, find: &FindProgram) {
        self.link_programs_with(find, &[]);
    }

    /// [`Project::link_programs`], with `open` texts replacing the files of each linked program on disk.
    pub fn link_programs_with(&mut self, find: &FindProgram, open: &[(PathBuf, String)]) {
        self.link_program_names(program_names(&self.files), find, open);
    }

    /// The qualified path of a callback value as a caller gives it: `@./after` (a function of this project),
    /// `@program` (its entry), or `@program/function`. The function must exist.
    pub fn callback_target(&self, value: &str) -> Result<String, String> {
        let target = match value.strip_prefix("@./") {
            Some(local) => local.to_string(),
            None => match value.strip_prefix('@').map(|k| self.program_binding(k)) {
                Some(Ok(Binding::Function(path) | Binding::Template { path: Some(path), .. })) => path,
                Some(Err(reason)) => return Err(reason),
                _ => return Err(format!("`{value}` is not a reference; write `@./name`, `@program` or `@program/function`")),
            },
        };
        match self.get(&target) {
            Some(_) => Ok(target),
            None => Err(format!("cannot find function `{value}`")),
        }
    }

    /// The `.struct.rein` files that function `from` uses: its struct parameter and its struct answers, as project
    /// paths that [`Project::get`] takes. A struct that does not resolve has none.
    fn struct_files(&self, from: &str, f: &Function) -> Vec<String> {
        let refs = f.struct_param().map(|p| p.ty.clone()).into_iter().chain(f.answer_struct_refs().into_iter().map(|(_, r)| r));
        refs.filter_map(|r| {
            let StructRef::Ref(r) = r else { return None };
            match program_type_path(&r.value) {
                Some((program, rest)) => {
                    let (file, _) = self.program_struct(from, program, rest).ok()?;
                    Some(format!("@{program}/{file}"))
                }
                None => {
                    let found = match from.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
                        Some((program, path)) => self.linked(program)?.project.struct_for(path, &r.value),
                        None => self.struct_for(from, &r.value),
                    };
                    let (file, _) = found.ok()?;
                    Some(self.qualify(from, &file))
                }
            }
        })
        .collect()
    }

    /// One error per fault that a hand-off from `name` can reach in other programs. A reference that does not resolve
    /// is one, and so is a fault in a reached file: a syntax error, or a used import that does not check. A struct file
    /// that a reached function uses is reached too, and so is a struct reference that does not resolve. A reference
    /// written in `name` itself is the checker's error, so it is not repeated here. The run would fail when it reached
    /// the fault, so the agent learns it before the first step.
    fn missing_programs(&self, name: &str, f: &Function) -> Vec<Diagnostic> {
        let bindings = self.bindings(name);
        let mut queue: VecDeque<String> = keys(f)
            .into_iter()
            .filter(|k| is_program_key(k))
            .filter_map(|k| bound_path(bindings.get(&k)?))
            .collect();
        let entries: BTreeSet<String> = queue.iter().cloned().collect();
        // A struct of another program that `name` uses is reached too. Its syntax error is reported below.
        queue.extend(self.struct_files(name, f).into_iter().filter(|s| s.starts_with('@')));
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let error = |e: ImportTypeError| Diagnostic::error(Span::default(), e.to_string());
        while let Some(from) = queue.pop_front() {
            if !seen.insert(from.clone()) {
                continue;
            }
            let Some(sf) = self.get(&from) else { continue };
            let Some((program, path)) = from.strip_prefix('@').and_then(|rest| rest.split_once('/')) else { continue };
            let Some(linked) = self.linked(program) else { continue };
            let broken = |reason: String| error(ImportTypeError::BrokenProgram { program: program.into(), from: from.clone(), reason });
            // A file with a syntax error has a partial tree, so only its error is reported, as in `check`. The checker
            // already reports the error of an entry that `name` itself refers to, so that entry is skipped here.
            if let Some(d) = sf.parse_diagnostics.first() {
                if !entries.contains(&from) {
                    out.push(broken(d.message.clone()));
                }
                continue;
            }
            let bindings = self.bindings(&from);
            for key in keys(&sf.function) {
                match bindings.get(&key) {
                    Some(b) => queue.extend(bound_path(b).map(|t| self.qualify(&from, &t))),
                    None if is_program_key(&key) => out.extend(self.unresolved(&from, &key).map(|reason| {
                        error(ImportTypeError::HandOff { from: from.clone(), target: key.clone(), reason })
                    })),
                    None => out.extend(self.unresolved(&from, &key).map(&broken)),
                }
            }
            // A used import is checked where its file lives: a local one in the owner, a program one from this project.
            // A function import that does not resolve is reported as a key above, so it is skipped here.
            for import in sf.function.imports.iter().filter(|i| i.used) {
                let is_function = !import.is_struct() && !import.is_schema();
                if is_function && !bindings.contains_key(import.reference()) {
                    continue;
                }
                let on_self = if import.is_schema() {
                    false
                } else if import.is_struct() {
                    program_type_path(import.reference()).is_some()
                } else {
                    is_program_key(import.reference())
                };
                let problem = match on_self {
                    true => crate::import_check::name_problem(self, &from, import),
                    false => crate::import_check::name_problem(&linked.project, path, import),
                };
                let Some((_, reason)) = problem else { continue };
                // A type of a third program fails in that program. `from` only imports it, so it is not to blame.
                let external = if is_function { is_program_key(import.reference()) } else { program_type_path(import.reference()).is_some() };
                if external && is_function {
                    out.push(error(ImportTypeError::HandOff { from: from.clone(), target: import.reference().into(), reason }));
                } else if external {
                    out.push(error(ImportTypeError::ImportedType { from: from.clone(), path: import.path.value.clone(), reason }));
                } else {
                    out.push(broken(reason));
                }
            }
            queue.extend(self.struct_files(&from, &sf.function));
            for (r, reason) in unbound_structs(&sf.function) {
                if matches!(r, StructRef::Ref(_)) && program_type_path(&r.name().value).is_some() {
                    out.push(error(ImportTypeError::ImportedType { from: from.clone(), path: r.name().value.clone(), reason }));
                } else {
                    out.push(broken(reason));
                }
            }
        }
        let mut seen = BTreeSet::new();
        out.retain(|d| seen.insert(d.message.clone()));
        out
    }

    /// Why the callee or reference `key`, written in function `from` of a linked program, does not resolve. `None`
    /// when it does.
    fn unresolved(&self, from: &str, key: &str) -> Option<String> {
        if is_program_key(key) {
            return self.undeclared(from, key).map(|e| e.to_string()).or_else(|| self.program_binding(key).err());
        }
        let (program, path) = from.strip_prefix('@')?.split_once('/')?;
        self.linked(program)?.project.binding_for(path, key).err()
    }

    /// Errors for the struct references of `f` that name another program and stay unbound. Only a project that was
    /// never linked has one: the link binds it in `bind_program_types`, so this reports the unlinked case. A named
    /// import of the struct reports it at the import, in `import_check`, so the reference is skipped here.
    fn unbound_program_structs(&self, f: &Function) -> Vec<Diagnostic> {
        let param = f.struct_param().filter(|_| f.input_struct.is_none()).map(|p| p.ty.clone());
        let answers = f.answer_struct_refs().into_iter().filter(|(a, _)| f.answer_struct(a).is_none()).map(|(_, r)| r);
        param
            .into_iter()
            .chain(answers)
            .filter_map(|r| {
                let StructRef::Ref(r) = r else { return None };
                if f.imports.iter().any(|i| i.is_struct() && i.reference() == r.value) {
                    return None;
                }
                let (program, rest) = program_type_path(&r.value)?;
                self.type_struct(self, program, rest).err().map(|e| Diagnostic::error(r.span, e.to_string()))
            })
            .collect()
    }

    /// The function to run after a hand-off from `from` to `target`. A target in another program is already
    /// `@program/path`. Inside a linked program (`from` is `@program/path`), a local target stays in that program.
    pub fn qualify(&self, from: &str, target: &str) -> String {
        match from.strip_prefix('@').and_then(|f| f.split_once('/')) {
            Some((program, _)) if !target.starts_with('@') => format!("@{program}/{target}"),
            _ => target.to_string(),
        }
    }

    /// Diagnostics that belong to the project, not to one function. They point at `main.rein`.
    pub fn project_diagnostics(&self) -> Vec<Diagnostic> {
        if self.files.contains_key(ENTRY) {
            return Vec::new();
        }
        vec![Diagnostic::error(Span::default(), "project has no main.rein; it is the agent's entry point")]
    }

    /// The branches of logic in the program: one for each `if`, and one for each `case` body of a `switch`.
    /// A linked program is its own program, so its branches do not count.
    pub fn branches(&self) -> usize {
        let mut count = 0;
        for sf in self.files.values() {
            walk_stmts(&sf.function.body, &mut |s| {
                count += match s {
                    Stmt::If { .. } => 1,
                    Stmt::Switch { cases, .. } => cases.len(),
                    Stmt::Request { .. } | Stmt::Const { .. } | Stmt::Return(_) => 0,
                }
            });
        }
        count
    }

    /// The error on the header of the entry when the program has more than [`MAX_PROGRAM_BRANCHES`].
    /// When the entry has no file, the error has no place in a file; it belongs on [`Project::marker_path`].
    /// It is not in [`Project::check`], because every error there stops a run. This one must not stop
    /// a program that is already installed.
    pub fn branch_diagnostic(&self) -> Option<Diagnostic> {
        let header = self.files.get(&self.entry).map_or_else(Span::default, |sf| sf.function.header);
        let count = self.branches();
        (count > MAX_PROGRAM_BRANCHES)
            .then(|| ProgramError::BranchLimit { count, limit: MAX_PROGRAM_BRANCHES }.at(header))
    }

    /// Errors in `rein.json`, such as a `maxFunctionLines` or a `maxLineLength` that is not a positive integer.
    pub fn manifest_diagnostics(&self) -> &[Diagnostic] {
        &self.manifest_diagnostics
    }

    /// The entry file, `main.rein` in the root. Project errors point here.
    pub fn marker_path(&self) -> PathBuf {
        self.root.join(MAIN_FILE)
    }

    /// Resolves an import path written in function `from` to the project path of a function.
    /// The path starts with `./` or `../`, has no extension, and is relative to the importing file's directory.
    pub fn resolve(&self, from: &str, source: &str) -> Result<String, String> {
        let name = join(from, source)?;
        if self.files.contains_key(&name) {
            Ok(name)
        } else {
            Err(format!("cannot find function `@{source}`"))
        }
    }

    /// What each callee and reference of `name` refers to, keyed by [`Callee::key`]. Unresolved ones are left out.
    pub fn bindings(&self, name: &str) -> BTreeMap<String, Binding<'_>> {
        if let Some((program, path)) = name.strip_prefix('@').and_then(|n| n.split_once('/')) {
            return self.linked_bindings(name, program, path);
        }
        let Some(sf) = self.files.get(name) else { return BTreeMap::new() };
        keys(&sf.function)
            .into_iter()
            .filter_map(|key| Some((key.clone(), self.binding_for(name, &key).ok()?)))
            .collect()
    }

    /// The bindings of `path` in the linked `program`, for the walk from `name` (`@program/path`). Every path is
    /// qualified: a local one gets the `@program/` prefix, and a program reference resolves in this project's flat
    /// table. So a callback or a hand-off value from any program names its function the same way.
    fn linked_bindings(&self, name: &str, program: &str, path: &str) -> BTreeMap<String, Binding<'_>> {
        let Some(linked) = self.linked(program) else { return BTreeMap::new() };
        let Some(sf) = linked.project.files.get(path) else { return BTreeMap::new() };
        let qualify = |p: String| match p.starts_with('@') {
            true => p,
            false => format!("@{program}/{p}"),
        };
        let mut out = BTreeMap::new();
        for key in keys(&sf.function) {
            let found = match is_program_key(&key) {
                true if self.undeclared(name, &key).is_some() => continue,
                true => self.program_binding(&key),
                false => linked.project.binding_for(path, &key),
            };
            let binding = match found {
                Ok(Binding::Function(p)) => Binding::Function(qualify(p)),
                Ok(Binding::Template { path, function }) => Binding::Template { path: path.map(qualify), function },
                Ok(Binding::Request) => Binding::Request,
                Err(_) => continue,
            };
            out.insert(key, binding);
        }
        out
    }

    /// What a callee or reference written in function `from` refers to, or why it does not resolve.
    /// A std name (no `./` or `../`) is a std item. Anything else is a path relative to `from`.
    pub fn binding_for(&self, from: &str, key: &str) -> Result<Binding<'_>, String> {
        if is_program_key(key) {
            if let Some(reason) = self.undeclared(from, key) {
                return Err(reason.to_string());
            }
            return self.program_binding(key);
        }
        if !(key.starts_with("./") || key.starts_with("../")) {
            return crate::stdlib::item(key);
        }
        let target = self.resolve(from, key)?;
        let function = &self.files.get(&target).ok_or_else(|| format!("cannot find function `@{key}`"))?.function;
        Ok(if function.is_template() {
            Binding::Template { path: Some(target), function }
        } else {
            Binding::Function(target)
        })
    }

    /// What `@program` or `@program/<entry>` names: the entry function of the linked program.
    /// Any other `@program/path` reaches inside the program and does not resolve.
    fn program_binding(&self, key: &str) -> Result<Binding<'_>, String> {
        let (program, path) = key.split_once('/').map_or((key, None), |(p, f)| (p, Some(f)));
        let linked = self.linked_program(program).map_err(|e| e.to_string())?;
        if let Some(path) = path.filter(|p| *p != linked.entry) {
            return Err(format!(
                "`@{program}/{path}` reaches inside program `{program}`; import its entry from `{program}` instead. \
                 If `{path}` must run alone, move it to its own program: https://rein-lang.com/docs/call-programs-by-entry"
            ));
        }
        let path = path.unwrap_or(&linked.entry);
        let function = &linked
            .project
            .files
            .get(path)
            .ok_or_else(|| format!("cannot find function `{path}` in program `{program}`"))?
            .function;
        let target = format!("@{program}/{path}");
        Ok(if function.is_template() { Binding::Template { path: Some(target), function } } else { Binding::Function(target) })
    }

    /// What a reference written in function `from` names, for the checker. A function reports the name and type of
    /// every parameter, and a template the names of all its parameters, so a call can bind them by name.
    fn kind_for(&self, from: &str, key: &str) -> Result<Kind, String> {
        let binding = self.binding_for(from, key)?;
        // A callee with a syntax error has a partial signature. Report that error, not a false arity error.
        if let Binding::Function(path) | Binding::Template { path: Some(path), .. } = &binding {
            if let Some(d) = self.get(path).and_then(|sf| sf.parse_diagnostics.first()) {
                return Err(format!("{} (in `{path}`)", d.message));
            }
        }
        Ok(match binding {
            Binding::Function(path) => {
                let (params, optional) = self.get(&path).map_or_else(
                    || (Vec::new(), Vec::new()),
                    |sf| {
                        let params = sf.function.inputs.iter().map(|i| (i.name.value.clone(), i.ty.clone())).collect();
                        (params, optional_names(sf.function.inputs.iter()))
                    },
                );
                Kind::Function { params, optional }
            }
            Binding::Template { function, .. } => Kind::Template {
                params: param_names(function.inputs.iter()),
                optional: optional_names(function.inputs.iter()),
            },
            Binding::Request => Kind::Request,
        })
    }

    /// Diagnostics per function, sorted by span: parse, single-file checks, cycles, and reachability.
    /// A file with a syntax error reports only that error. Its tree is partial.
    pub fn check(&self) -> BTreeMap<String, Vec<Diagnostic>> {
        let adj = self.adjacency(|_| true);
        let hand_off = self.adjacency(|e| !e.awaited);
        let unasked = self.adjacency(|e| !self.asks(e));
        let reachable = self.reachable_from_entry();
        let placements = self.placements(&adj, reachable.as_ref());
        self.files
            .iter()
            .map(|(name, sf)| {
                if !sf.parse_diagnostics.is_empty() {
                    return (name.clone(), sf.parse_diagnostics.clone());
                }
                let mut diags = Vec::new();
                let resolve = |path: &str| self.kind_for(name, path);
                diags.extend(check_function(&sf.function, name, &resolve));
                diags.extend(self.missing_programs(name, &sf.function));
                diags.extend(self.unbound_program_structs(&sf.function));
                diags.extend(crate::import_check::check(self, name, &sf.function));
                diags.extend(crate::deprecation::check(self, name, sf));
                if !is_struct(name) {
                    diags.extend(check_length(&sf.function, name, &sf.text, self.max_function_lines));
                }
                if *name == self.entry && sf.function.timeout.is_none() && sf.function.name.is_some() {
                    let message = format!(
                        "`{name}` has no `@timeout`; add `@timeout(\"10m\")` above it, or `@timeout(0)` for no limit. `rein migrate timeouts` adds `@timeout(0)`"
                    );
                    diags.push(Diagnostic::error(sf.function.header, message));
                }
                diags.extend(check_line_length(&sf.text, self.max_line_length));
                diags.extend(check_if_blank_lines(&sf.function, &sf.text));
                let bindings = self.bindings(name);
                diags.extend(self.cycle_warnings(name, &sf.function, &bindings, &hand_off, &unasked));
                diags.extend(self.answer_union_warnings(name, &sf.function));
                if !is_struct(name) && reachable.as_ref().is_some_and(|r| !r.contains(name)) {
                    let span = sf.function.doc.as_ref().map_or_else(Span::default, |d| d.span);
                    let entry = &self.entry;
                    diags.push(Diagnostic::warning(span, format!("`{name}` is not reachable from {entry}")));
                }
                if let Some(placement) = placements.get(name) {
                    let span = sf.function.doc.as_ref().map_or_else(Span::default, |d| d.span);
                    diags.push(Diagnostic::warning(span, placement.message(name)));
                }
                diags.sort_by_key(|d| (d.span.start, d.span.end));
                (name.clone(), diags)
            })
            .collect()
    }

    /// The functions a call of `start` reaches by hand-off, each with the literal arguments it was given. A
    /// `switch` on a literal argument takes only the case of that literal, so a dispatcher like `pr-split`
    /// (`phase="check_blocked"`) reaches one phase's functions and not the others.
    fn dispatch_reach(&self, start: String, known: BTreeMap<String, String>) -> BTreeSet<(String, BTreeMap<String, String>)> {
        let mut seen = BTreeSet::new();
        let mut queue = vec![(start, known)];
        while let Some((g, known)) = queue.pop() {
            if !seen.insert((g.clone(), known.clone())) {
                continue;
            }
            let Some(sf) = self.get(&g) else { continue };
            let bindings = self.bindings(&g);
            let mut returns = Vec::new();
            select_returns(&sf.function.body, &known, &mut returns);
            for ret in returns {
                let (key, args) = match ret {
                    ReturnValue::Ref(r) => (r.value.as_str(), &[][..]),
                    ReturnValue::Call(c) => (c.callee.key(), c.args.as_slice()),
                    ReturnValue::Text(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => continue,
                };
                let Some(Binding::Function(path)) = bindings.get(key) else { continue };
                queue.push((self.qualify(&g, path), literal_args(args, &known)));
            }
        }
        seen
    }

    /// A `const` answer of a call that is a union, such as `const s: "a" | "b" = await @program(...)`, can take
    /// any member the callee can answer. The callee's answers are the union answers of the functions it reaches by
    /// hand-off. A warning for each member that no `switch` or `if` on the answer names: the code after the chain
    /// handles it. The reach includes every phase of a program, so a member of another phase can warn too.
    fn answer_union_warnings(&self, name: &str, f: &Function) -> Vec<Diagnostic> {
        let bindings = self.bindings(name);
        let mut out = Vec::new();
        walk_stmts(&f.body, &mut |s| {
            let Stmt::Request { response, awaited: Awaited::Call(ret), span } = s else { return };
            if !matches!(response.ty, InputType::Choice(_)) {
                return;
            }
            let key = match ret {
                ReturnValue::Ref(r) => r.value.as_str(),
                ReturnValue::Call(c) => c.callee.key(),
                ReturnValue::Text(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => return,
            };
            let Some(Binding::Function(path)) = bindings.get(key) else { return };
            let callee = self.qualify(name, path);
            let args = match ret {
                ReturnValue::Call(c) => c.args.as_slice(),
                _ => &[],
            };
            let declared: BTreeSet<String> = match &response.ty {
                InputType::Choice(members) => members.iter().map(|m| m.value.clone()).collect(),
                _ => BTreeSet::new(),
            };
            let (mut answered, mut offered) = (BTreeSet::new(), BTreeSet::new());
            for g in self.dispatch_reach(callee.clone(), literal_args(args, &BTreeMap::new())) {
                let Some(sf) = self.get(&g.0) else { continue };
                // An answer is a union the function switches on: its `switch` gives the text the caller gets.
                let mut switched = BTreeSet::new();
                walk_stmts(&sf.function.body, &mut |t| {
                    if let Stmt::Switch { subject, .. } = t {
                        switched.insert(subject.value.clone());
                    }
                });
                walk_stmts(&sf.function.body, &mut |t| {
                    if let Stmt::Request { response: r, .. } = t {
                        if let (InputType::Choice(members), true) = (&r.ty, switched.contains(&r.name.value)) {
                            for m in members {
                                answered.insert(m.value.clone());
                                let mut known = g.1.clone();
                                known.insert(r.name.value.clone(), m.value.clone());
                                offered.extend(self.ending_words(&g.0, known, &m.value, &declared));
                            }
                        }
                    }
                });
            }
            // Only a union that shares a member with the caller's is the same answer, not another phase's.
            if answered.is_disjoint(&declared) {
                return;
            }
            let handled = named_members(&f.body, &response.name.value);
            let shown = if callee.starts_with('@') { callee } else { format!("@./{callee}") };
            for member in offered.difference(&handled) {
                let answer = &response.name.value;
                let message = format!("`{answer}` can be `{member}`, which `{shown}` answers; no `switch` or `if` on `{answer}` names it");
                out.push(Diagnostic::warning(*span, message));
            }
        });
        out
    }

    /// The words the caller can get from `function` when `known` holds the answer `member`: each text it ends with
    /// that is one of the caller's `words`. Hand-offs are followed. Any other end, or no end, counts as `member`.
    fn ending_words(
        &self,
        function: &str,
        known: BTreeMap<String, String>,
        member: &str,
        words: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for (g, known) in self.dispatch_reach(function.to_string(), known) {
            let bindings = self.bindings(&g);
            let mut returns = Vec::new();
            if let Some(sf) = self.get(&g) {
                select_returns(&sf.function.body, &known, &mut returns);
            }
            if returns.is_empty() {
                out.insert(member.to_string());
            }
            for ret in returns {
                let text = match ret {
                    ReturnValue::Text(t) => t.value.as_str(),
                    ReturnValue::Template(lit) => match lit.pieces.as_slice() {
                        [Piece::Text(t)] => t.as_str(),
                        _ => member,
                    },
                    ReturnValue::Ref(r) if matches!(bindings.get(&r.value), Some(Binding::Function(_))) => continue,
                    ReturnValue::Call(c) if matches!(bindings.get(c.callee.key()), Some(Binding::Function(_))) => continue,
                    ReturnValue::Ref(_) | ReturnValue::Call(_) | ReturnValue::Callback(_) => member,
                };
                out.insert(if words.contains(text) { text } else { member }.to_string());
            }
        }
        out
    }

    /// Where function `name` belongs when one other function calls it: in a folder named after that caller,
    /// next to the caller's file. Callees of the entry stay in the entry's folder, the program root.
    /// None when `name` is a struct, the entry, not reachable from the entry, has no caller or more than one,
    /// is already in place, or cannot move there because the path is taken or another function belongs there too.
    pub fn nest_target(&self, name: &str) -> Option<String> {
        let adj = self.adjacency(|_| true);
        let reachable = self.reachable_from_entry();
        match self.placements(&adj, reachable.as_ref()).remove(name)? {
            Placement { home, clash, .. } if clash.is_empty() => Some(home),
            _ => None,
        }
    }

    /// The nesting warning of each function that is not where the rule puts it. A function not reachable from
    /// the entry is left out: the reachability warning covers it, and unreachable functions that call each
    /// other would each be told to move into the other's folder. When reachability is unknown (the entry is
    /// missing or has a syntax error), no function is left out on that ground, so none gets a warning at all.
    /// A target path that another file already has is left out too, since the move cannot happen. Two
    /// functions with one target name each other.
    fn placements(
        &self,
        adj: &BTreeMap<String, BTreeSet<String>>,
        reachable: Option<&BTreeSet<String>>,
    ) -> BTreeMap<String, Placement> {
        let Some(reachable) = reachable else { return BTreeMap::new() };
        let callers = callers_of(adj);
        let mut out: BTreeMap<String, Placement> = BTreeMap::new();
        for (name, _) in self.functions() {
            if !reachable.contains(name) {
                continue;
            }
            let Some((caller, home)) = self.misplaced(name, &callers) else { continue };
            if self.files.contains_key(&home) {
                continue;
            }
            out.insert(name.clone(), Placement { caller: caller.to_string(), home, clash: Vec::new() });
        }
        let homes: Vec<(String, String)> = out.iter().map(|(n, p)| (n.clone(), p.home.clone())).collect();
        for (name, placement) in &mut out {
            placement.clash =
                homes.iter().filter(|(n, h)| n != name && *h == placement.home).map(|(n, _)| n.clone()).collect();
        }
        out
    }

    /// The entry function: `entry` in `rein.json` without `.rein`, else `main`.
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// The only caller of `name` and the project path `name` should have, when it is not there yet.
    fn misplaced<'a>(&self, name: &str, callers: &'a BTreeMap<String, BTreeSet<String>>) -> Option<(&'a str, String)> {
        // The root `main` stays: the project needs it, as `project_diagnostics` says.
        if is_struct(name) || name == self.entry || name == ENTRY {
            return None;
        }
        let mut only = callers.get(name)?.iter();
        let (Some(caller), None) = (only.next(), only.next()) else { return None };
        let base = name.rsplit('/').next().unwrap_or(name);
        let folder = if *caller == self.entry { caller.rsplit_once('/').map(|(d, _)| d) } else { Some(caller.as_str()) };
        let home = folder.map_or_else(|| base.to_string(), |d| format!("{d}/{base}"));
        // A caller inside the function's own folder moves with it, so the function can never reach that folder.
        // The entry inside it would move too, and `rein.json` would name a file that is gone.
        let folder = format!("{name}/");
        // A path the loader skips would drop the function out of the project.
        let blocked = home.starts_with(&folder) || self.entry.starts_with(&folder) || !self.loads(&home);
        (home != name && !blocked).then_some((caller.as_str(), home))
    }

    /// Whether the loader finds a function at the project path `path` in this project: [`loadable_path`], and no
    /// folder on the way below the root holds its own `main.rein`, which makes that folder another flow.
    pub fn loads(&self, path: &str) -> bool {
        let folders: Vec<&str> = path.split('/').collect();
        let mut below_root = (1..folders.len()).map(|n| folders[..n].join("/"));
        loadable_path(path) && !below_root.any(|d| self.root.join(d).join(MAIN_FILE).is_file())
    }

    /// Distinct `(function, reference)` pairs for every `@program` or `@program/function` in the project.
    pub fn program_refs(&self) -> Vec<(String, String)> {
        let pairs = self.files.iter().flat_map(|(name, sf)| {
            keys(&sf.function).into_iter().filter(|k| is_program_key(k)).map(move |k| (name.clone(), k))
        });
        pairs.collect()
    }

    /// Whether a `@program` reference or a type import names a program. Only then does the editor link programs.
    pub fn names_programs(&self) -> bool {
        !program_names(&self.files).is_empty()
    }

    /// Distinct `(from, to)` pairs for every return of an imported function that resolves.
    pub fn references(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .flat_map(|(name, sf)| {
                let bindings = self.bindings(name);
                ref_sites(&sf.function, &bindings).into_iter().map(move |e| (name.clone(), e.to))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Functions reachable from the entry (`main`, or `entry` in `rein.json`) through references. A callback that a
    /// call passes, such as `then=@./after`, counts too. None when the entry is missing or has a syntax error.
    fn reachable_from_entry(&self) -> Option<BTreeSet<String>> {
        let entry = self.files.get(&self.entry)?;
        if !entry.parse_diagnostics.is_empty() {
            return None;
        }
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::from([self.entry.clone()]);
        while let Some(name) = queue.pop_front() {
            if seen.insert(name.clone()) {
                queue.extend(self.bindings(&name).into_values().filter_map(|b| match b {
                    Binding::Function(path) | Binding::Template { path: Some(path), .. } if !path.starts_with('@') => Some(path),
                    _ => None,
                }));
            }
        }
        Some(seen)
    }

    /// Edges between functions: each resolved import that is returned or awaited, if `keep` holds for it.
    fn adjacency(&self, keep: impl Fn(&Edge) -> bool) -> BTreeMap<String, BTreeSet<String>> {
        self.files
            .iter()
            .map(|(name, sf)| {
                let bindings = self.bindings(name);
                let edges = ref_sites(&sf.function, &bindings).into_iter().filter(|e| keep(e)).map(|e| e.to).collect();
                (name.clone(), edges)
            })
            .collect()
    }

    /// Whether a question comes before the call of `e` or right after it: an answer above the call, or a parameter
    /// of the target that the call leaves to ask.
    fn asks(&self, e: &Edge) -> bool {
        e.asked
            || self.files.get(&e.to).is_some_and(|target| {
                target.function.inputs.iter().any(|i| !i.ty.is_passed() && !e.forwarded.contains(&i.name.value))
            })
    }

    /// One warning per return or await in `f` that closes a cycle with no answer in it. A cycle is exempt only when
    /// it has an `await` edge and an edge that [`Self::asks`], so each level of the recursion asks a new key.
    /// `hand_off` holds the returns only. `unasked` holds the edges that ask nothing.
    fn cycle_warnings(
        &self,
        name: &str,
        f: &Function,
        bindings: &BTreeMap<String, Binding<'_>>,
        hand_off: &BTreeMap<String, BTreeSet<String>>,
        unasked: &BTreeMap<String, BTreeSet<String>>,
    ) -> Vec<Diagnostic> {
        ref_sites(f, bindings)
            .into_iter()
            .filter_map(|e| {
                // A cycle of returns only has no await, so it replays the same answers.
                let hand_off_back = (!e.awaited).then(|| path_between(hand_off, &e.to, name)).flatten();
                // A cycle where no edge has a question before it asks nothing new at any level.
                let unasked_back = (!self.asks(&e)).then(|| path_between(unasked, &e.to, name)).flatten();
                let back = hand_off_back.or(unasked_back)?;
                let chain: Vec<&str> =
                    std::iter::once(name).chain(back.iter().map(String::as_str)).collect();
                Some(Diagnostic::warning(
                    e.span,
                    format!("reference cycle: {}; Rein has no loops yet", chain.join(" -> ")),
                ))
            })
            .collect()
    }
}

/// Where the nesting rule puts a function that is not there yet.
struct Placement {
    /// The only caller.
    caller: String,
    /// The project path the function belongs at.
    home: String,
    /// Other functions that belong at the same path. Then none of them can move until one is renamed.
    clash: Vec<String>,
}

impl Placement {
    /// The warning for function `name`.
    fn message(&self, name: &str) -> String {
        let Placement { caller, home, clash } = self;
        if clash.is_empty() {
            return format!(
                "`{name}` is only called by `{caller}`; move it to `{home}.rein` so the folders show the process. \
                 The move changes its answer keys"
            );
        }
        let others: Vec<String> = clash.iter().map(|c| format!("`{c}`")).collect();
        format!(
            "`{name}` is only called by `{caller}`, but `{home}.rein` is also the place for {}; rename one of them, \
             then move each into the folder of its caller",
            others.join(", ")
        )
    }
}

/// The callers of each function, from the edges. A function that calls itself is not its own caller.
fn callers_of(adj: &BTreeMap<String, BTreeSet<String>>) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, tos) in adj {
        for to in tos.iter().filter(|t| *t != from) {
            out.entry(to.clone()).or_default().insert(from.clone());
        }
    }
    out
}

/// The project path that `@<source>`, written in function `from`, points to. The path starts with `./` or
/// `../`, has no extension, is relative to the folder of `from`, and stays inside the root.
pub fn join(from: &str, source: &str) -> Result<String, String> {
    check_relative(source)?;
    if source
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.') && last != "..")
    {
        return Err("references have no extension".into());
    }
    resolve(from, source)
}

/// Errors unless the import path `source` starts with `./` or `../`.
fn check_relative(source: &str) -> Result<(), String> {
    if source.starts_with("./") || source.starts_with("../") {
        Ok(())
    } else {
        Err(format!(
            "a file path is relative: write `import {{ name }} from \"./{source}\"`"
        ))
    }
}

/// The project path that the relative import path `source` names, written in function `from`. Unlike [`join`], it
/// allows dots in the last segment, so `./x.v2` gives `x.v2`. It errors when the path leaves the root.
fn resolve(from: &str, source: &str) -> Result<String, String> {
    // The importing file's directory, as name segments. `ci/fix` starts in `ci`.
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in source.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "the path \"{source}\" leaves the project root"
                    ));
                }
            }
            s => parts.push(s),
        }
    }
    Ok(parts.join("/"))
}

/// Why a local struct reference does not resolve. `Missing` is a `.struct.rein` file that is not there, and `file`
/// is its project path. `MissingImport` is the same for a named import, which names the import form. `NoExport` is a
/// file that holds no `export default interface`, with the parse error that caused it, if any. `Invalid` is any other
/// failure, with its message.
pub(crate) enum StructError {
    Missing { source: String, file: String },
    MissingImport { path: String, name: String },
    NoExport { file: String, cause: Option<String> },
    Invalid(String),
}

/// The shared struct `rest` (without `.struct`) of the installed program `program`, whose project is `owner`.
fn struct_of_owner<'a>(owner: &'a Project, program: &str, rest: &str) -> Result<(String, &'a Struct), ImportTypeError> {
    owner.local_struct(ENTRY, &format!("./{rest}"), &format!("{program}/{rest}")).map_err(|e| match e {
        StructError::Missing { file, .. } => ImportTypeError::MissingType { program: program.into(), path: format!("{program}/{file}") },
        other => ImportTypeError::InProgram { program: program.into(), reason: other.to_string() },
    })
}

/// The message for a local struct reference whose file is missing.
fn missing_struct_message(source: &str) -> String {
    let base = source.rsplit('/').next().unwrap_or(source);
    format!("cannot find struct `@{source}`; a shared struct is a `{base}.struct.rein` file")
}

impl std::fmt::Display for StructError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { source, .. } => f.write_str(&missing_struct_message(source)),
            Self::MissingImport { path, name } => {
                let base = path.strip_suffix(STRUCT_SUFFIX).unwrap_or(path).rsplit('/').next().unwrap_or_default();
                write!(
                    f,
                    "cannot find struct `{path}`; add a `{base}.struct.rein` file that holds \
                     `export default interface {name}`"
                )
            }
            Self::NoExport { file, cause: Some(cause) } => {
                write!(f, "`{file}.rein` has no valid `export default interface`: {cause}")
            }
            Self::NoExport { file, cause: None } => write!(
                f,
                "`{file}.rein` has no `export default interface`; write `export default interface Name {{ ... }}` in it"
            ),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

/// Why a schema import did not load. `Missing` is a file that is not there; `Invalid` is any other failure.
enum SchemaError {
    Missing { path: String, file: String },
    Invalid(String),
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { path, file } => write!(f, "cannot find schema `{path}`; add a `{file}` file"),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

/// The schema type that the import path `path` of function `from` names. The path has no `.schema.json` extension in
/// the import, so its file is `<same path>.schema.json` in the project. Errors when the file is missing or invalid,
/// and the error names the file. This is the only place that derives the schema file name.
fn load_schema(root: &Path, from: &str, path: &str) -> Result<Arc<UserSchema>, SchemaError> {
    check_relative(path).map_err(SchemaError::Invalid)?;
    let resolved = resolve(from, path).map_err(SchemaError::Invalid)?;
    let base = resolved.strip_suffix(SCHEMA_SUFFIX).unwrap_or(&resolved);
    let file = format!("{base}{SCHEMA_FILE_EXT}");
    let text = match fs::read_to_string(root.join(&file)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(SchemaError::Missing { path: path.into(), file });
        }
        Err(e) => return Err(SchemaError::Invalid(format!("cannot read schema `{file}`: {e}"))),
    };
    UserSchema::load(&text)
        .map(Arc::new)
        .map_err(|e| SchemaError::Invalid(format!("`{file}`: {e}")))
}

/// Walks `dir`. `seen` holds canonical directories already visited, so a symlink loop ends.
/// Unreadable subdirectories are skipped. Only an unreadable `dir` itself is an error.
fn collect(
    dir: &Path,
    out: &mut Vec<(PathBuf, io::Result<String>)>,
    seen: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    if !seen.insert(fs::canonicalize(dir)?) {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        // `metadata` follows symlinks. A broken link fails here and is skipped.
        let Ok(meta) = fs::metadata(&path) else { continue };
        if meta.is_dir() {
            if skips_folder(&path, &file_name) {
                continue;
            }
            let _ = collect(&path, out, seen);
        } else if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rein") {
            let read = fs::read_to_string(&path);
            out.push((path, read));
        }
    }
    Ok(())
}

/// Whether the loader skips a folder of this name: hidden folders, `target` and `node_modules`.
pub fn skipped_folder(name: &str) -> bool {
    name.starts_with('.') || name == "target" || name == "node_modules"
}

/// Whether the loader skips the folder `dir` named `name`: [`skipped_folder`], or a folder with its own `main.rein`,
/// which is another flow.
pub fn skips_folder(dir: &Path, name: &str) -> bool {
    skipped_folder(name) || dir.join(MAIN_FILE).is_file()
}

/// Whether the loader finds a function at the project path `path`, such as `merge/fix`: no folder on the way is
/// skipped, and it is not a `main` below the root, which would make its folder another flow.
pub fn loadable_path(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    !parts.iter().any(|p| skipped_folder(p)) && (parts.is_empty() || file != ENTRY)
}

/// Whether a reference key names another program: it is not a relative path and not a std name.
fn is_program_key(key: &str) -> bool {
    !(key.starts_with("./") || key.starts_with("../")) && crate::stdlib::item(key).is_err()
}

/// The program names that `@program` references in `files` name, and the programs that type imports name, such as
/// `review-handler` for `review-handler/findings.schema`.
fn program_names(files: &BTreeMap<String, SourceFile>) -> BTreeSet<String> {
    // Only a type path that `path_error` accepts names a program: a function path is an error, not a link.
    let types = files
        .values()
        .flat_map(|sf| &sf.function.imports)
        .filter(|i| path_error(&i.path.value).is_none())
        .filter_map(|i| program_type_path(&i.path.value));
    files
        .values()
        .flat_map(|sf| keys(&sf.function))
        .filter(|k| is_program_key(k))
        .map(|k| k.split('/').next().unwrap_or_default().to_string())
        .chain(types.map(|(program, _)| program.to_string()))
        .collect()
}

/// The function a binding runs, if it runs one.
fn bound_path(b: &Binding<'_>) -> Option<String> {
    match b {
        Binding::Function(path) | Binding::Template { path: Some(path), .. } => Some(path.clone()),
        _ => None,
    }
}

/// The struct references of `f` that do not bind, with the reason. A reference that a used import names is left out:
/// that import reports its own failure.
fn unbound_structs(f: &Function) -> Vec<(StructRef, String)> {
    let param = f.struct_param().map(|p| (p.ty.clone(), f.input_struct.as_ref()));
    let answers = f.answer_struct_refs().into_iter().map(|(a, r)| (r, f.answer_struct(&a)));
    param
        .into_iter()
        .chain(answers)
        .filter_map(|(r, found)| {
            let Some(Err(reason)) = found else { return None };
            let imported = f.imports.iter().any(|i| i.used && i.is_struct() && i.reference() == r.name().value);
            (!imported).then(|| (r, reason.clone()))
        })
        .collect()
}

/// The names of some parameters, in order.
fn param_names<'a>(inputs: impl Iterator<Item = &'a Input>) -> Vec<String> {
    inputs.map(|i| i.name.value.clone()).collect()
}

/// The returns a walk of `stmts` takes, given the literal values of the parameters: a `switch` on a literal takes
/// only its matching case, and any other `switch` takes every case.
fn select_returns<'a>(stmts: &'a [Stmt], known: &BTreeMap<String, String>, out: &mut Vec<&'a ReturnValue>) {
    for s in stmts {
        match s {
            Stmt::Return(r) => out.push(&r.value),
            Stmt::If { then, .. } => select_returns(then, known, out),
            Stmt::Switch { subject, cases, .. } => {
                for case in cases {
                    let taken = match known.get(&subject.value) {
                        Some(v) => case.values.iter().any(|c| c.value == *v),
                        None => true,
                    };
                    if taken {
                        select_returns(&case.body, known, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The literal arguments of a call, by name. A name argument passes the literal it has in `known`, if any.
fn literal_args(args: &[Arg], known: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    args.iter()
        .filter_map(|a| {
            let name = a.name.as_ref()?.value.clone();
            let value = match &a.value {
                Value::Str(s) => s.value.clone(),
                Value::Name(n) => known.get(&n.value)?.clone(),
                _ => return None,
            };
            Some((name, value))
        })
        .collect()
}

/// The members of union `answer` that a `switch` case or an `if` comparison of `body` names.
fn named_members(body: &[Stmt], answer: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    walk_stmts(body, &mut |s| match s {
        Stmt::Switch { subject, cases, .. } if subject.value == answer => {
            for case in cases {
                out.extend(case.values.iter().map(|v| v.value.clone()));
            }
        }
        Stmt::If { cond, .. } | Stmt::Const { cond, .. } => compared(cond, answer, &mut out),
        _ => {}
    });
    out
}

/// Adds each member that `cond` compares `answer` with, `!==` included.
fn compared(cond: &Expr, answer: &str, out: &mut BTreeSet<String>) {
    match cond {
        Expr::Compare { var, value, .. } if var.value == answer => {
            out.insert(value.value.clone());
        }
        Expr::Not(inner, _) => compared(inner, answer, out),
        Expr::And(a, b) | Expr::Or(a, b) => {
            compared(a, answer, out);
            compared(b, answer, out);
        }
        Expr::Var(_) | Expr::Compare { .. } => {}
    }
}

/// The names of the parameters with a default, which a call may leave out.
fn optional_names<'a>(inputs: impl Iterator<Item = &'a Input>) -> Vec<String> {
    inputs.filter(|i| i.default.is_some()).map(|i| i.name.value.clone()).collect()
}

/// `ci/fix.rein` under `root` gives `ci/fix`.
fn name_under(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    if rel.extension()?.to_str()? != "rein" {
        return None;
    }
    let parts: Vec<String> = rel
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

/// Every callee and reference key used in `f`, sorted and without repeats.
fn keys(f: &Function) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    walk_stmts(&f.body, &mut |s| match s {
        Stmt::Return(Spanned { value: ReturnValue::Ref(reference), .. })
        | Stmt::Request { awaited: Awaited::Call(ReturnValue::Ref(reference)), .. } => {
            out.insert(reference.value.clone());
        }
        Stmt::Return(Spanned { value: ReturnValue::Call(call), .. })
        | Stmt::Request { awaited: Awaited::Call(ReturnValue::Call(call)), .. } => {
            for c in call.calls() {
                out.insert(c.callee.key().to_string());
                // A reference passed as an argument, such as a callback `then=@./after`, is a key too.
                out.extend(c.args.iter().filter_map(|a| match &a.value {
                    Value::Ref(r) => Some(r.value.clone()),
                    _ => None,
                }));
            }
        }
        Stmt::Request { awaited: Awaited::Request { callee, arg, .. }, .. } => {
            out.insert(callee.value.clone());
            if let Value::Call(call) = arg {
                out.extend(call.calls().into_iter().map(|c| c.callee.key().to_string()));
            }
        }
        _ => {}
    });
    out
}

/// An edge from one function to a project function: a return or an `await` of a resolved reference.
struct Edge {
    /// The target project path.
    to: String,
    /// The span of the statement.
    span: Span,
    /// Whether the statement is an `await` call (`await @./x`), which asks a new key at each level.
    awaited: bool,
    /// Whether a `request` or `await` answer is above the statement, in the same block or an enclosing one.
    asked: bool,
    /// The parameters of the target that get a parameter of the caller, unchanged. They ask nothing new. A literal
    /// or a `const` is not here, since it can end the recursion.
    forwarded: Vec<String>,
}

/// Edges from `f` to project functions: each return of a reference, and each call of a reference. Std names are
/// not edges, and a program is another project, not an edge.
fn ref_sites(f: &Function, bindings: &BTreeMap<String, Binding<'_>>) -> Vec<Edge> {
    let mut out = Vec::new();
    sites_in(f, &f.body, false, bindings, &mut out);
    out
}

/// The parameters of the target of `call` that get a parameter of `f` by its bare name.
fn forwarded(f: &Function, call: &crate::ast::Call) -> Vec<String> {
    call.args
        .iter()
        .filter(|a| matches!(&a.value, Value::Name(n) if f.input(&n.value).is_some()))
        .filter_map(|a| a.name.as_ref().map(|name| name.value.clone()))
        .collect()
}

/// The edges of one block. `asked` says a question came before the block. A question in a branch does not count
/// after the branch, since the branch may not run.
fn sites_in(
    f: &Function,
    stmts: &[Stmt],
    mut asked: bool,
    bindings: &BTreeMap<String, Binding<'_>>,
    out: &mut Vec<Edge>,
) {
    for s in stmts {
        let awaited = matches!(s, Stmt::Request { awaited: Awaited::Call(_), .. });
        let mut push = |key: &str, forwarded: Vec<String>| match bindings.get(key) {
            Some(Binding::Function(path)) if !path.starts_with('@') => {
                out.push(Edge { to: path.clone(), span: s.span(), awaited, asked, forwarded });
            }
            Some(Binding::Template { path: Some(path), .. }) if !path.starts_with('@') => {
                out.push(Edge { to: path.clone(), span: s.span(), awaited, asked, forwarded });
            }
            _ => {}
        };
        let callee_is_ref = |c: &crate::ast::Call| matches!(c.callee, Callee::Ref(_));
        match s {
            Stmt::Return(Spanned { value: ReturnValue::Ref(reference), .. })
            | Stmt::Request { awaited: Awaited::Call(ReturnValue::Ref(reference)), .. } => push(&reference.value, Vec::new()),
            Stmt::Return(Spanned { value: ReturnValue::Call(call), .. })
            | Stmt::Request { awaited: Awaited::Call(ReturnValue::Call(call)) | Awaited::Request { arg: Value::Call(call), .. }, .. } => {
                call.calls().into_iter().filter(|c| callee_is_ref(c)).for_each(|c| push(c.callee.key(), forwarded(f, c)));
            }
            _ => {}
        }
        match s {
            Stmt::If { then, .. } => sites_in(f, then, asked, bindings, out),
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    sites_in(f, &c.body, asked, bindings, out);
                }
            }
            // The answer comes after the statement's own edge, so later statements see it.
            Stmt::Request { .. } => asked = true,
            Stmt::Const { .. } | Stmt::Return(_) => {}
        }
    }
}

/// Shortest chain of functions from `from` to `to`, both included.
fn path_between(adj: &BTreeMap<String, BTreeSet<String>>, from: &str, to: &str) -> Option<Vec<String>> {
    let mut prev: BTreeMap<&str, &str> = BTreeMap::new();
    let mut seen: BTreeSet<&str> = BTreeSet::from([from]);
    let mut queue: VecDeque<&str> = VecDeque::from([from]);
    while let Some(node) = queue.pop_front() {
        if node == to {
            let mut path = vec![node.to_string()];
            let mut cur = node;
            while let Some(&p) = prev.get(cur) {
                path.push(p.to_string());
                cur = p;
            }
            path.reverse();
            return Some(path);
        }
        for next in adj.get(node).into_iter().flatten().map(String::as_str) {
            if seen.insert(next) {
                prev.insert(next, node);
                queue.push_back(next);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;

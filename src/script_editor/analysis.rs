//! Luau + live Roblox DataModel static analysis, hover docs, signature help,
//! and go-to-definition for the Script Editor.
//!
//! Combines Luau's recovering syntax parser (`runtime::check_diagnostics`) with
//! a fast lexical scope + Roblox reflection + live `WeakDom` pass so pasted or
//! edited scripts immediately catch missing DataModel paths, unknown globals,
//! unused locals, invalid Enum/API members, unreachable code, and deprecated
//! calls.

use std::collections::HashSet;
use std::ops::Range;

use rbx_dom_weak::types::Ref;
use rbx_dom_weak::WeakDom;
use rustudio_core::api::{self, Api};
use rustudio_engine::runtime::{self, DiagSeverity, ScriptDiag};

use super::{tokenize, Tok};

// ------------------------------------------------------------------ public types

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GotoTarget {
    /// Jump to a declaration inside the current script (1-based line, 1-based col).
    Local { line: usize, col: usize },
    /// Open another Script / ModuleScript instance in a tab.
    Script(Ref),
    /// Select a DataModel instance in Explorer.
    Instance(Ref),
}

#[derive(Debug, Clone)]
pub struct DeclSymbol {
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub span: Range<usize>,
    pub type_label: String,
    pub params: Option<Vec<String>>,
    pub scope_start: usize,
    pub scope_end: usize,
}

#[derive(Debug, Clone)]
pub struct HoverInfo {
    pub title: String,
    pub detail: Option<String>,
    pub goto: Option<GotoTarget>,
}

#[derive(Debug, Clone)]
pub struct SignatureHelp {
    pub callee: String,
    pub params: Vec<String>,
    pub active_param: usize,
    pub ret: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AnalysisResult {
    pub diags: Vec<ScriptDiag>,
    pub symbols: Vec<DeclSymbol>,
    /// Resolved hover & go-to entries indexed by byte range.
    pub hovers: Vec<(Range<usize>, HoverInfo)>,
}

impl AnalysisResult {
    pub fn hover_at(&self, byte_idx: usize) -> Option<&HoverInfo> {
        self.hovers
            .iter()
            .find(|(r, _)| byte_idx >= r.start && byte_idx <= r.end)
            .map(|(_, h)| h)
    }

    pub fn goto_at(&self, byte_idx: usize) -> Option<GotoTarget> {
        self.hover_at(byte_idx).and_then(|h| h.goto.clone())
    }
}

// ------------------------------------------------------------------ value types

#[derive(Debug, Clone)]
enum VarType {
    Unknown,
    Instance { class: String, dom_ref: Option<Ref> },
    EnumRoot,
    EnumType(String),
    Library(&'static str),
    Datatype(&'static str),
    Function { params: Vec<String> },
}

impl VarType {
    fn label(&self) -> String {
        match self {
            VarType::Unknown => "any".to_string(),
            VarType::Instance { class, .. } => class.clone(),
            VarType::EnumRoot => "Enums".to_string(),
            VarType::EnumType(e) => format!("Enum.{e}"),
            VarType::Library(l) => format!("library {l}"),
            VarType::Datatype(d) => (*d).to_string(),
            VarType::Function { params } => format!("({}) -> ()", params.join(", ")),
        }
    }
}

#[derive(Debug, Clone)]
struct LocalBinding {
    name: String,
    line: usize,
    col: usize,
    span: Range<usize>,
    ty: VarType,
    used: bool,
    is_param: bool,
    #[allow(dead_code)]
    scope_depth: usize,
}

// ------------------------------------------------------------------ built-in tables

const LUAU_ROBLOX_GLOBALS: &[&str] = &[
    // Luau standard functions & libraries
    "assert", "collectgarbage", "coroutine", "debug", "error", "gcinfo",
    "getfenv", "getmetatable", "ipairs", "loadstring", "math", "newproxy",
    "next", "os", "pairs", "pcall", "print", "rawequal", "rawget", "rawlen",
    "rawset", "require", "select", "setfenv", "setmetatable", "string",
    "table", "tonumber", "tostring", "type", "typeof", "unpack", "utf8",
    "xpcall", "bit32", "buffer", "vector", "_G", "_VERSION",
    // Roblox globals & environment
    "game", "Game", "workspace", "Workspace", "script", "shared", "plugin",
    "Enum", "warn", "task", "tick", "time", "elapsedTime", "wait", "spawn",
    "delay", "ypcall", "settings", "UserSettings", "version", "Version",
    "stats", "Stats", "DebuggerManager", "LoadLibrary", "printidentity",
    "typeof", "utf8",
    // Roblox datatypes
    "Axes", "BrickColor", "CatalogSearchParams", "CFrame", "Color3",
    "ColorSequence", "ColorSequenceKeypoint", "Content", "DateTime",
    "DockWidgetPluginGuiInfo", "Faces", "FloatCurveKey", "Font", "Instance",
    "NumberRange", "NumberSequence", "NumberSequenceKeypoint", "OverlapParams",
    "Path2DControlPoint", "PathWaypoint", "PhysicalProperties", "Random",
    "Ray", "RaycastParams", "Rect", "Region3", "Region3int16",
    "RotationCurveKey", "Secret", "SecurityCapabilities", "SharedTable",
    "TweenInfo", "UDim", "UDim2", "Vector2", "Vector2int16", "Vector3",
    "Vector3int16",
];

fn library_members(lib: &str) -> Option<&'static [&'static str]> {
    Some(match lib {
        "math" => &[
            "abs", "acos", "asin", "atan", "atan2", "ceil", "clamp", "cos",
            "cosh", "deg", "exp", "floor", "fmod", "frexp", "huge", "ldexp",
            "lerp", "log", "log10", "map", "max", "min", "modf", "noise",
            "pi", "pow", "rad", "random", "randomseed", "round", "sign",
            "sin", "sinh", "sqrt", "tan", "tanh",
        ],
        "string" => &[
            "byte", "char", "find", "format", "gmatch", "gsub", "len",
            "lower", "match", "pack", "packsize", "rep", "reverse", "split",
            "sub", "unpack", "upper",
        ],
        "table" => &[
            "clear", "clone", "concat", "create", "find", "foreach",
            "foreachi", "freeze", "getn", "insert", "isfrozen", "maxn",
            "move", "pack", "remove", "sort", "unpack",
        ],
        "task" => &["cancel", "defer", "delay", "desynchronize", "spawn", "synchronize", "wait"],
        "coroutine" => &["close", "create", "isyieldable", "resume", "running", "status", "wrap", "yield"],
        "bit32" => &[
            "arshift", "band", "bnot", "bor", "btest", "byteswap", "bxor",
            "countlz", "countrz", "extract", "lrotate", "lshift", "replace",
            "rrotate", "rshift",
        ],
        "buffer" => &[
            "copy", "create", "fill", "fromstring", "len", "readbits",
            "readf32", "readf64", "readi8", "readi16", "readi32",
            "readstring", "readu8", "readu16", "readu32", "tostring",
            "writebits", "writef32", "writef64", "writei8", "writei16",
            "writei32", "writestring", "writeu8", "writeu16", "writeu32",
        ],
        "os" => &["clock", "date", "difftime", "time"],
        "utf8" => &["char", "charpattern", "codepoint", "codes", "graphemes", "len", "nfcnormalize", "nfdnormalize", "offset"],
        "debug" => &["dumpheap", "info", "loadmodule", "profilebegin", "profileend", "resetmemorycategory", "setmemorycategory", "traceback"],
        _ => return None,
    })
}

fn datatype_members(dt: &str) -> Option<&'static [&'static str]> {
    Some(match dt {
        "Instance" => &["new", "fromExisting"],
        "Vector3" => &["new", "zero", "one", "xAxis", "yAxis", "zAxis", "FromAxis", "FromNormalId", "fromAxis", "fromNormalId"],
        "Vector2" => &["new", "zero", "one", "xAxis", "yAxis"],
        "CFrame" => &[
            "new", "identity", "Angles", "fromEulerAngles", "fromEulerAnglesXYZ",
            "fromEulerAnglesYXZ", "fromOrientation", "fromAxisAngle", "fromMatrix",
            "lookAt", "lookAlong",
        ],
        "UDim2" => &["new", "fromScale", "fromOffset"],
        "UDim" => &["new"],
        "Color3" => &["new", "fromRGB", "fromHSV", "fromHex", "toHSV"],
        "BrickColor" => &[
            "new", "palette", "random", "Random", "White", "Gray", "DarkGray",
            "Black", "Red", "Yellow", "Green", "Blue",
        ],
        "TweenInfo" => &["new"],
        "NumberRange" => &["new"],
        "NumberSequence" => &["new"],
        "NumberSequenceKeypoint" => &["new"],
        "ColorSequence" => &["new"],
        "ColorSequenceKeypoint" => &["new"],
        "Rect" => &["new"],
        "Ray" => &["new"],
        "RaycastParams" => &["new"],
        "OverlapParams" => &["new"],
        "Region3" => &["new"],
        "Region3int16" => &["new"],
        "PhysicalProperties" => &["new"],
        "DateTime" => &["now", "fromUnixTimestamp", "fromUnixTimestampMillis", "fromIsoDate", "fromUniversalTime", "fromLocalTime"],
        "Font" => &["new", "fromEnum", "fromId", "fromName"],
        "Random" => &["new"],
        "Axes" => &["new"],
        "Faces" => &["new"],
        "PathWaypoint" => &["new"],
        "CatalogSearchParams" => &["new"],
        "DockWidgetPluginGuiInfo" => &["new"],
        "FloatCurveKey" => &["new"],
        "RotationCurveKey" => &["new"],
        "Content" => &["none", "fromUri", "fromAssetId", "fromObject"],
        "SecurityCapabilities" => &["new", "fromCurrent"],
        "SharedTable" => &["new", "clone", "cloneAndFreeze", "clear", "increment", "isFrozen", "size", "update"],
        _ => return None,
    })
}

/// Curated function signatures for signature help & hover docs.
fn builtin_signature(name: &str) -> Option<(&'static [&'static str], &'static str)> {
    Some(match name {
        "Instance.new" => (&["className: string", "parent: Instance?"], "Instance"),
        "Instance.fromExisting" => (&["instance: Instance"], "Instance"),
        "UDim2.new" => (&["xScale: number", "xOffset: number", "yScale: number", "yOffset: number"], "UDim2"),
        "UDim2.fromScale" => (&["xScale: number", "yScale: number"], "UDim2"),
        "UDim2.fromOffset" => (&["xOffset: number", "yOffset: number"], "UDim2"),
        "UDim.new" => (&["scale: number", "offset: number"], "UDim"),
        "Vector3.new" => (&["x: number?", "y: number?", "z: number?"], "Vector3"),
        "Vector2.new" => (&["x: number?", "y: number?"], "Vector2"),
        "CFrame.new" => (&["x: number", "y: number", "z: number"], "CFrame"),
        "CFrame.Angles" => (&["rx: number", "ry: number", "rz: number"], "CFrame"),
        "CFrame.lookAt" => (&["at: Vector3", "lookAt: Vector3", "up: Vector3?"], "CFrame"),
        "Color3.new" => (&["r: number?", "g: number?", "b: number?"], "Color3"),
        "Color3.fromRGB" => (&["r: number", "g: number", "b: number"], "Color3"),
        "Color3.fromHSV" => (&["h: number", "s: number", "v: number"], "Color3"),
        "Color3.fromHex" => (&["hex: string"], "Color3"),
        "TweenInfo.new" => (
            &[
                "time: number?",
                "easingStyle: Enum.EasingStyle?",
                "easingDirection: Enum.EasingDirection?",
                "repeatCount: number?",
                "reverses: boolean?",
                "delayTime: number?",
            ],
            "TweenInfo",
        ),
        "task.wait" => (&["duration: number?"], "number"),
        "task.spawn" => (&["f: (...any) -> ...any", "...: any"], "thread"),
        "task.defer" => (&["f: (...any) -> ...any", "...: any"], "thread"),
        "task.delay" => (&["duration: number", "f: (...any) -> ...any", "...: any"], "thread"),
        "task.cancel" => (&["thread: thread"], "()"),
        "string.format" => (&["formatString: string", "...: any"], "string"),
        "string.sub" => (&["s: string", "i: number", "j: number?"], "string"),
        "string.find" => (&["s: string", "pattern: string", "init: number?", "plain: boolean?"], "(number?, number?)"),
        "string.gsub" => (&["s: string", "pattern: string", "repl: string | table | function", "n: number?"], "(string, number)"),
        "string.split" => (&["s: string", "separator: string?"], "{string}"),
        "table.insert" => (&["t: {T}", "pos_or_value: number | T", "value: T?"], "()"),
        "table.remove" => (&["t: {T}", "pos: number?"], "T?"),
        "table.find" => (&["t: {T}", "value: T", "init: number?"], "number?"),
        "table.clone" => (&["t: T"], "T"),
        "table.concat" => (&["t: {string}", "sep: string?", "i: number?", "j: number?"], "string"),
        "table.sort" => (&["t: {T}", "comp: ((T, T) -> boolean)?"], "()"),
        "math.clamp" => (&["x: number", "min: number", "max: number"], "number"),
        "math.lerp" => (&["a: number", "b: number", "t: number"], "number"),
        "math.random" => (&["m: number?", "n: number?"], "number"),
        "pcall" => (&["f: (...any) -> ...any", "...: any"], "(boolean, ...any)"),
        "xpcall" => (&["f: (...any) -> ...any", "err: (any) -> any", "...: any"], "(boolean, ...any)"),
        "require" => (&["module: ModuleScript | number"], "any"),
        "print" => (&["...: any"], "()"),
        "warn" => (&["...: any"], "()"),
        "error" => (&["message: any", "level: number?"], "never"),
        "assert" => (&["value: T", "message: string?"], "T"),
        "pairs" => (&["t: {[K]: V}"], "iterator"),
        "ipairs" => (&["t: {V}"], "iterator"),
        "typeof" => (&["value: any"], "string"),
        "tonumber" => (&["value: any", "base: number?"], "number?"),
        "tostring" => (&["value: any"], "string"),
        // Common Roblox methods
        "GetService" => (&["className: string"], "Instance"),
        "WaitForChild" => (&["childName: string", "timeOut: number?"], "Instance?"),
        "FindFirstChild" => (&["name: string", "recursive: boolean?"], "Instance?"),
        "FindFirstChildOfClass" => (&["className: string"], "Instance?"),
        "FindFirstChildWhichIsA" => (&["className: string", "recursive: boolean?"], "Instance?"),
        "GetAttribute" => (&["attribute: string"], "any"),
        "SetAttribute" => (&["attribute: string", "value: any"], "()"),
        "IsA" => (&["className: string"], "boolean"),
        "Clone" => (&[], "Instance"),
        "Destroy" => (&[], "()"),
        "Connect" => (&["func: (...any) -> ()"], "RBXScriptConnection"),
        "Once" => (&["func: (...any) -> ()"], "RBXScriptConnection"),
        "Wait" => (&[], "...any"),
        "Create" => (&["instance: Instance", "tweenInfo: TweenInfo", "propertyTable: {[string]: any}"], "Tween"),
        "SendMessage" => (&["topic: string", "...: any"], "()"),
        _ => return None,
    })
}

// ------------------------------------------------------------------ reflection helpers

fn api_find_member<'a>(api: &'a Api, class: &'a str, member: &str) -> Option<(&'a str, &'a api::Member)> {
    let mut cur = Some(class);
    while let Some(cname) = cur {
        let c = api.classes.get(cname)?;
        if let Some(m) = c.members.get(member) {
            return Some((cname, m));
        }
        cur = c.superclass.as_deref();
    }
    None
}

fn dom_find_child(dom: &WeakDom, parent: Ref, name: &str) -> Option<(Ref, String)> {
    let inst = dom.get_by_ref(parent)?;
    for &c in inst.children() {
        if let Some(ci) = dom.get_by_ref(c) {
            if ci.name == name {
                return Some((c, ci.class.to_string()));
            }
        }
    }
    None
}

fn dom_find_service(dom: &WeakDom, service_class: &str) -> Option<Ref> {
    for &c in dom.root().children() {
        if let Some(ci) = dom.get_by_ref(c) {
            if ci.class.as_str() == service_class || ci.name == service_class {
                return Some(c);
            }
        }
    }
    None
}

// ------------------------------------------------------------------ token helpers

#[derive(Debug, Clone)]
struct STok {
    range: Range<usize>,
    kind: Tok,
    line: usize,
    col: usize,
}

fn sig_tokens(src: &str) -> Vec<STok> {
    let mut starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    let pos_of = |byte: usize| -> (usize, usize) {
        let idx = match starts.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        (idx + 1, byte.saturating_sub(starts[idx]) + 1)
    };
    let mut out = Vec::new();
    for (r, k) in tokenize(src) {
        if k == Tok::Comment {
            continue;
        }
        let s = &src[r.clone()];
        if k == Tok::Plain && s.trim().is_empty() {
            continue;
        }
        let (line, col) = pos_of(r.start);
        out.push(STok { range: r, kind: k, line, col });
    }
    out
}

fn is_ident(tok: &STok, src: &str) -> bool {
    if !matches!(tok.kind, Tok::Plain | Tok::Global) {
        return false;
    }
    let s = &src[tok.range.clone()];
    let mut cs = s.chars();
    let Some(first) = cs.next() else { return false };
    (first.is_ascii_alphabetic() || first == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn unquote_string(s: &str) -> Option<&str> {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        Some(&s[1..s.len() - 1])
    } else {
        None
    }
}

fn is_type_keyword(word: &str) -> bool {
    matches!(
        word,
        "any" | "boolean" | "number" | "string" | "nil" | "never" | "unknown" | "thread" | "buffer" | "vector" | "typeof"
    )
}

// ------------------------------------------------------------------ main analyzer

pub fn analyze_script(
    src: &str,
    name: &str,
    dom: Option<&WeakDom>,
    script_ref: Option<Ref>,
) -> AnalysisResult {
    let mut diags = runtime::check_diagnostics(src, name);
    let api = api::get();
    let toks = sig_tokens(src);
    let globals_set: HashSet<&str> = LUAU_ROBLOX_GLOBALS.iter().copied().collect();

    let mut scopes: Vec<Vec<LocalBinding>> = vec![Vec::new()];
    let mut all_symbols: Vec<DeclSymbol> = Vec::new();
    let mut hovers: Vec<(Range<usize>, HoverInfo)> = Vec::new();
    let mut type_names: HashSet<String> = HashSet::new();

    // Track block depth & unreachable state per block.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BlockKind {
        Chunk,
        Block,
        Table,
        Paren,
    }
    let mut block_stack: Vec<(BlockKind, bool)> = vec![(BlockKind::Chunk, false)];

    let pop_scope = |scopes: &mut Vec<Vec<LocalBinding>>,
                         all_symbols: &mut Vec<DeclSymbol>,
                         diags: &mut Vec<ScriptDiag>,
                         scope_end: usize| {
        if let Some(frame) = scopes.pop() {
            for b in frame {
                if !b.used && !b.name.starts_with('_') && !b.is_param {
                    diags.push(ScriptDiag {
                        severity: DiagSeverity::Warning,
                        line: b.line,
                        col: b.col,
                        end_line: b.line,
                        end_col: b.col + b.name.len(),
                        message: format!("Unused local variable '{}'", b.name),
                    });
                }
                all_symbols.push(DeclSymbol {
                    name: b.name,
                    line: b.line,
                    col: b.col,
                    span: b.span,
                    type_label: b.ty.label(),
                    params: match b.ty {
                        VarType::Function { params } => Some(params),
                        _ => None,
                    },
                    scope_start: 0,
                    scope_end,
                });
            }
        }
    };

    let lookup_local = |scopes: &[Vec<LocalBinding>], name: &str| -> Option<(usize, usize)> {
        for (si, frame) in scopes.iter().enumerate().rev() {
            for (bi, b) in frame.iter().enumerate().rev() {
                if b.name == name {
                    return Some((si, bi));
                }
            }
        }
        None
    };

    let resolve_root_type = |word: &str, scopes: &[Vec<LocalBinding>]| -> (VarType, Option<GotoTarget>) {
        if let Some((si, bi)) = lookup_local(scopes, word) {
            let b = &scopes[si][bi];
            return (
                b.ty.clone(),
                Some(GotoTarget::Local { line: b.line, col: b.col }),
            );
        }
        match word {
            "game" | "Game" => (
                VarType::Instance {
                    class: "DataModel".into(),
                    dom_ref: dom.map(|d| d.root_ref()),
                },
                None,
            ),
            "workspace" | "Workspace" => (
                VarType::Instance {
                    class: "Workspace".into(),
                    dom_ref: dom.and_then(|d| dom_find_service(d, "Workspace")),
                },
                dom.and_then(|d| dom_find_service(d, "Workspace")).map(GotoTarget::Instance),
            ),
            "script" => {
                let cls = dom
                    .and_then(|d| script_ref.and_then(|r| d.get_by_ref(r)))
                    .map(|i| i.class.to_string())
                    .unwrap_or_else(|| "Script".into());
                (
                    VarType::Instance { class: cls, dom_ref: script_ref },
                    script_ref.map(GotoTarget::Instance),
                )
            }
            "Enum" => (VarType::EnumRoot, None),
            w if library_members(w).is_some() => {
                // Map to static &'static str
                let lib = match w {
                    "math" => "math",
                    "string" => "string",
                    "table" => "table",
                    "task" => "task",
                    "coroutine" => "coroutine",
                    "bit32" => "bit32",
                    "buffer" => "buffer",
                    "os" => "os",
                    "utf8" => "utf8",
                    "debug" => "debug",
                    _ => "",
                };
                (VarType::Library(lib), None)
            }
            w if datatype_members(w).is_some() => {
                let dt = LUAU_ROBLOX_GLOBALS
                    .iter()
                    .copied()
                    .find(|&g| g == w)
                    .unwrap_or("Instance");
                (VarType::Datatype(dt), None)
            }
            _ => (VarType::Unknown, None),
        }
    };

    // Infer the type of a simple RHS expression starting at `idx` (handles
    // `game:GetService("X")`, `Instance.new("X")`, `script.Parent`, `x.Y`,
    // `x:FindFirstChildOfClass("X")`, `x:WaitForChild("Y")`, `x:Clone()`, etc.).
    let infer_expr = |start: usize, scopes: &[Vec<LocalBinding>]| -> VarType {
        let Some(first) = toks.get(start) else { return VarType::Unknown };
        let w = &src[first.range.clone()];
        if w == "function" {
            let mut params = Vec::new();
            if toks.get(start + 1).is_some_and(|t| &src[t.range.clone()] == "(") {
                let mut k = start + 2;
                while let Some(pt) = toks.get(k) {
                    let ps = &src[pt.range.clone()];
                    if ps == ")" {
                        break;
                    }
                    if is_ident(pt, src) {
                        params.push(ps.to_string());
                    }
                    k += 1;
                }
            }
            return VarType::Function { params };
        }
        if !is_ident(first, src) {
            return VarType::Unknown;
        }
        let (mut cur, _) = resolve_root_type(w, scopes);
        let mut j = start + 1;
        while let Some(op) = toks.get(j) {
            let ops = &src[op.range.clone()];
            if ops != "." && ops != ":" {
                break;
            }
            let Some(mem) = toks.get(j + 1) else { break };
            if !is_ident(mem, src) {
                break;
            }
            let mname = &src[mem.range.clone()];
            j += 2;
            // Handle call `(...)`
            let arg_str = if toks.get(j).is_some_and(|t| &src[t.range.clone()] == "(") {
                let s_arg = toks
                    .get(j + 1)
                    .filter(|t| t.kind == Tok::Str)
                    .and_then(|t| unquote_string(&src[t.range.clone()]));
                // Skip balanced parens
                let mut depth = 0i32;
                while let Some(pt) = toks.get(j) {
                    match &src[pt.range.clone()] {
                        "(" => depth += 1,
                        ")" => {
                            depth -= 1;
                            j += 1;
                            if depth <= 0 {
                                break;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                Some(s_arg)
            } else {
                None
            };

            cur = match cur {
                VarType::Datatype("Instance") if ops == "." && mname == "new" => {
                    if let Some(Some(cls)) = arg_str {
                        VarType::Instance { class: cls.to_string(), dom_ref: None }
                    } else {
                        VarType::Instance { class: "Instance".into(), dom_ref: None }
                    }
                }
                VarType::Instance { class, dom_ref } => {
                    if ops == ":" {
                        match mname {
                            "GetService" | "FindService" => {
                                if let Some(Some(svc)) = arg_str {
                                    VarType::Instance {
                                        class: svc.to_string(),
                                        dom_ref: dom.and_then(|d| dom_find_service(d, svc)),
                                    }
                                } else {
                                    VarType::Unknown
                                }
                            }
                            "FindFirstChildOfClass" | "FindFirstChildWhichIsA" => {
                                if let Some(Some(cls)) = arg_str {
                                    let child_ref = dom.and_then(|d| {
                                        dom_ref.and_then(|pr| {
                                            d.get_by_ref(pr)?.children().iter().copied().find(|&c| {
                                                d.get_by_ref(c).is_some_and(|ci| ci.class.as_str() == cls)
                                            })
                                        })
                                    });
                                    VarType::Instance { class: cls.to_string(), dom_ref: child_ref }
                                } else {
                                    VarType::Unknown
                                }
                            }
                            "WaitForChild" | "FindFirstChild" => {
                                if let (Some(Some(cname)), Some(d), Some(pr)) = (arg_str, dom, dom_ref) {
                                    if let Some((cr, ccls)) = dom_find_child(d, pr, cname) {
                                        VarType::Instance { class: ccls, dom_ref: Some(cr) }
                                    } else {
                                        VarType::Instance { class: "Instance".into(), dom_ref: None }
                                    }
                                } else {
                                    VarType::Instance { class: "Instance".into(), dom_ref: None }
                                }
                            }
                            "Clone" => VarType::Instance { class, dom_ref },
                            _ => VarType::Unknown,
                        }
                    } else if mname == "Parent" {
                        if let (Some(d), Some(pr)) = (dom, dom_ref) {
                            if let Some(inst) = d.get_by_ref(pr) {
                                let parent_ref = inst.parent();
                                if let Some(pinst) = d.get_by_ref(parent_ref) {
                                    VarType::Instance {
                                        class: pinst.class.to_string(),
                                        dom_ref: Some(parent_ref),
                                    }
                                } else {
                                    VarType::Instance { class: "Instance".into(), dom_ref: None }
                                }
                            } else {
                                VarType::Unknown
                            }
                        } else {
                            VarType::Instance { class: "Instance".into(), dom_ref: None }
                        }
                    } else if let Some(vc) = api.and_then(|a| a.prop_value_class(&class, mname)) {
                        let child_ref = if let (Some(d), Some(pr)) = (dom, dom_ref) {
                            dom_find_child(d, pr, mname).map(|(r, _)| r)
                        } else {
                            None
                        };
                        VarType::Instance { class: vc.to_string(), dom_ref: child_ref }
                    } else if let (Some(d), Some(pr)) = (dom, dom_ref) {
                        if let Some((cr, ccls)) = dom_find_child(d, pr, mname) {
                            VarType::Instance { class: ccls, dom_ref: Some(cr) }
                        } else {
                            VarType::Unknown
                        }
                    } else {
                        VarType::Unknown
                    }
                }
                VarType::EnumRoot if ops == "." => VarType::EnumType(mname.to_string()),
                _ => VarType::Unknown,
            };
        }
        cur
    };

    // Walk token stream!
    let mut i = 0usize;
    let n = toks.len();
    let mut in_type_annotation = false;
    let mut type_brace_depth = 0i32;

    while i < n {
        let tok = &toks[i];
        let w = &src[tok.range.clone()];

        // Skip Luau type annotations (`:: T`, `: T` after parameter/local, `type Foo = ...`).
        if in_type_annotation {
            let is_arrow_gt = w == ">"
                && i > 0
                && &src[toks[i - 1].range.clone()] == "-"
                && toks[i - 1].range.end == tok.range.start;
            match w {
                "{" | "(" | "<" => type_brace_depth += 1,
                "}" | ")" => {
                    if type_brace_depth > 0 {
                        type_brace_depth -= 1;
                        i += 1;
                        continue;
                    } else {
                        in_type_annotation = false;
                    }
                }
                ">" if !is_arrow_gt => {
                    if type_brace_depth > 0 {
                        type_brace_depth -= 1;
                        i += 1;
                        continue;
                    } else {
                        in_type_annotation = false;
                    }
                }
                "=" | "," | ";" | "do" | "then" | "in" | "end" => {
                    if type_brace_depth == 0 {
                        in_type_annotation = false;
                    }
                }
                _ => {
                    // End type annotation on newline when not inside braces/parens
                    // and not continuing with `|` / `&` / `->` / `?` / `.`.
                    if type_brace_depth == 0
                        && i > 0
                        && tok.line > toks[i - 1].line
                        && !matches!(w, "|" | "&" | "->" | "?" | ".")
                        && !matches!(&src[toks[i - 1].range.clone()], "|" | "&" | "->" | ">" | ":" | "::")
                    {
                        in_type_annotation = false;
                    } else {
                        i += 1;
                        continue;
                    }
                }
            }
            if in_type_annotation {
                i += 1;
                continue;
            }
        }

        // Check unreachable code after `return`/`break`/`continue` in the same block.
        if let Some((BlockKind::Block | BlockKind::Chunk, true)) = block_stack.last() {
            if !matches!(w, "end" | "else" | "elseif" | "until" | ";" | ")" | "}" | "]") {
                // Report once per unreachable block.
                if let Some(top) = block_stack.last_mut() {
                    top.1 = false;
                }
                diags.push(ScriptDiag {
                    severity: DiagSeverity::Warning,
                    line: tok.line,
                    col: tok.col,
                    end_line: tok.line,
                    end_col: tok.col + w.len(),
                    message: "Unreachable code after return/break/continue".into(),
                });
            }
        }

        // Type cast `:: ...` (note: tokenizer emits adjacent `:` `:` tokens)
        let is_double_colon = w == "::"
            || (w == ":"
                && toks
                    .get(i + 1)
                    .is_some_and(|nt| &src[nt.range.clone()] == ":" && nt.range.start == tok.range.end));
        if is_double_colon {
            in_type_annotation = true;
            type_brace_depth = 0;
            i += if w == "::" { 1 } else { 2 };
            continue;
        }

        // `type Foo = ...` / `export type Foo = ...`
        if (w == "type" || (w == "export" && toks.get(i + 1).is_some_and(|t| &src[t.range.clone()] == "type")))
            && toks.get(i + if w == "export" { 2 } else { 1 }).is_some_and(|t| is_ident(t, src))
            && toks.get(i + if w == "export" { 3 } else { 2 }).is_some_and(|t| matches!(&src[t.range.clone()], "=" | "<"))
        {
            let name_idx = i + if w == "export" { 2 } else { 1 };
            type_names.insert(src[toks[name_idx].range.clone()].to_string());
            let mut k = name_idx + 1;
            let mut bd = 0i32;
            while k < n {
                let kw = &src[toks[k].range.clone()];
                let is_arrow_gt = kw == ">"
                    && k > 0
                    && &src[toks[k - 1].range.clone()] == "-"
                    && toks[k - 1].range.end == toks[k].range.start;
                match kw {
                    "{" | "(" | "<" => bd += 1,
                    "}" | ")" => bd = (bd - 1).max(0),
                    ">" if !is_arrow_gt => bd = (bd - 1).max(0),
                    _ => {}
                }
                if bd == 0
                    && k > name_idx + 1
                    && toks[k].line > toks[k - 1].line
                    && !matches!(kw, "|" | "&" | "->")
                    && !matches!(&src[toks[k - 1].range.clone()], "|" | "&" | "=" | ">")
                {
                    break;
                }
                k += 1;
            }
            i = k;
            continue;
        }

        // Track block structure for lexical scopes.
        match (tok.kind, w) {
            (Tok::Op, "{") => {
                block_stack.push((BlockKind::Table, false));
                i += 1;
                continue;
            }
            (Tok::Op, "}") => {
                if matches!(block_stack.last(), Some((BlockKind::Table, _))) {
                    block_stack.pop();
                }
                i += 1;
                continue;
            }
            (Tok::Op, "(") => {
                block_stack.push((BlockKind::Paren, false));
                i += 1;
                continue;
            }
            (Tok::Op, ")") => {
                if matches!(block_stack.last(), Some((BlockKind::Paren, _))) {
                    block_stack.pop();
                }
                i += 1;
                continue;
            }
            (Tok::Keyword, "then" | "do" | "repeat") => {
                block_stack.push((BlockKind::Block, false));
                scopes.push(Vec::new());
                i += 1;
                continue;
            }
            (Tok::Keyword, "else") => {
                pop_scope(&mut scopes, &mut all_symbols, &mut diags, tok.range.start);
                if let Some(top) = block_stack.last_mut() {
                    top.1 = false;
                }
                scopes.push(Vec::new());
                i += 1;
                continue;
            }
            (Tok::Keyword, "elseif") => {
                pop_scope(&mut scopes, &mut all_symbols, &mut diags, tok.range.start);
                if matches!(block_stack.last(), Some((BlockKind::Block, _))) {
                    block_stack.pop();
                }
                i += 1;
                continue;
            }
            (Tok::Keyword, "end" | "until") => {
                if scopes.len() > 1 {
                    pop_scope(&mut scopes, &mut all_symbols, &mut diags, tok.range.end);
                }
                if matches!(block_stack.last(), Some((BlockKind::Block, _))) {
                    block_stack.pop();
                }
                i += 1;
                continue;
            }
            (Tok::Keyword, "return" | "break" | "continue") => {
                // Mark unreachable only once the statement's expression ends (skip return expr).
                if w != "return" {
                    if let Some(top) = block_stack.last_mut() {
                        if matches!(top.0, BlockKind::Block | BlockKind::Chunk) {
                            top.1 = true;
                        }
                    }
                }
                i += 1;
                continue;
            }
            (Tok::Keyword, "local") => {
                // `local function foo(a, b)`
                if toks.get(i + 1).is_some_and(|t| &src[t.range.clone()] == "function") {
                    if let Some(fn_tok) = toks.get(i + 2).filter(|t| is_ident(t, src)) {
                        let fn_name = src[fn_tok.range.clone()].to_string();
                        let mut params = Vec::new();
                        let mut param_toks = Vec::new();
                        let mut k = i + 3;
                        if toks.get(k).is_some_and(|t| &src[t.range.clone()] == "(") {
                            k += 1;
                            let mut colon_skip = false;
                            let mut pd = 0i32;
                            while let Some(pt) = toks.get(k) {
                                let ps = &src[pt.range.clone()];
                                if ps == ")" && pd == 0 {
                                    k += 1;
                                    break;
                                }
                                if ps == "(" || ps == "{" || ps == "<" {
                                    pd += 1;
                                } else if ps == ")" || ps == "}" || ps == ">" {
                                    pd = (pd - 1).max(0);
                                } else if ps == "," && pd == 0 {
                                    colon_skip = false;
                                } else if ps == ":" && pd == 0 {
                                    colon_skip = true;
                                } else if !colon_skip && pd == 0 && is_ident(pt, src) {
                                    params.push(ps.to_string());
                                    param_toks.push(pt.clone());
                                }
                                k += 1;
                            }
                        }
                        let ty = VarType::Function { params: params.clone() };
                        let depth = scopes.len();
                        hovers.push((
                            fn_tok.range.clone(),
                            HoverInfo {
                                title: format!("local function {fn_name}({})", params.join(", ")),
                                detail: None,
                                goto: Some(GotoTarget::Local { line: fn_tok.line, col: fn_tok.col }),
                            },
                        ));
                        if let Some(frame) = scopes.last_mut() {
                            frame.push(LocalBinding {
                                name: fn_name,
                                line: fn_tok.line,
                                col: fn_tok.col,
                                span: fn_tok.range.clone(),
                                ty,
                                used: false,
                                is_param: false,
                                scope_depth: depth,
                            });
                        }
                        block_stack.push((BlockKind::Block, false));
                        let mut fn_scope = Vec::new();
                        for pt in param_toks {
                            let pn = src[pt.range.clone()].to_string();
                            hovers.push((
                                pt.range.clone(),
                                HoverInfo {
                                    title: format!("parameter {pn}: any"),
                                    detail: None,
                                    goto: Some(GotoTarget::Local { line: pt.line, col: pt.col }),
                                },
                            ));
                            fn_scope.push(LocalBinding {
                                name: pn,
                                line: pt.line,
                                col: pt.col,
                                span: pt.range,
                                ty: VarType::Unknown,
                                used: false,
                                is_param: true,
                                scope_depth: depth + 1,
                            });
                        }
                        scopes.push(fn_scope);
                        i = k;
                        // Skip optional return type `: T`
                        if toks.get(i).is_some_and(|t| &src[t.range.clone()] == ":") {
                            in_type_annotation = true;
                            type_brace_depth = 0;
                            i += 1;
                        }
                        continue;
                    }
                }

                // `local a, b = expr`
                let mut decls: Vec<STok> = Vec::new();
                let mut k = i + 1;
                while let Some(dt) = toks.get(k) {
                    if !is_ident(dt, src) {
                        break;
                    }
                    decls.push(dt.clone());
                    k += 1;
                    // Optional `: Type`
                    if toks.get(k).is_some_and(|t| &src[t.range.clone()] == ":") {
                        k += 1;
                        let mut td = 0i32;
                        while let Some(tt) = toks.get(k) {
                            let ts = &src[tt.range.clone()];
                            let is_arrow_gt = ts == ">"
                                && k > 0
                                && &src[toks[k - 1].range.clone()] == "-"
                                && toks[k - 1].range.end == tt.range.start;
                            match ts {
                                "(" | "{" | "<" => td += 1,
                                ")" | "}" => td = (td - 1).max(0),
                                ">" if !is_arrow_gt => td = (td - 1).max(0),
                                "," | "=" if td == 0 => break,
                                _ => {
                                    if td == 0 && toks[k].line > toks[k - 1].line {
                                        break;
                                    }
                                }
                            }
                            k += 1;
                        }
                    }
                    if toks.get(k).is_some_and(|t| &src[t.range.clone()] == ",") {
                        k += 1;
                    } else {
                        break;
                    }
                }
                let has_eq = toks.get(k).is_some_and(|t| &src[t.range.clone()] == "=");
                let first_ty = if has_eq && decls.len() == 1 {
                    infer_expr(k + 1, &scopes)
                } else {
                    VarType::Unknown
                };
                let depth = scopes.len();
                for (di, dt) in decls.into_iter().enumerate() {
                    let dname = src[dt.range.clone()].to_string();
                    let ty = if di == 0 { first_ty.clone() } else { VarType::Unknown };
                    hovers.push((
                        dt.range.clone(),
                        HoverInfo {
                            title: format!("local {dname}: {}", ty.label()),
                            detail: None,
                            goto: Some(GotoTarget::Local { line: dt.line, col: dt.col }),
                        },
                    ));
                    if let Some(frame) = scopes.last_mut() {
                        frame.push(LocalBinding {
                            name: dname,
                            line: dt.line,
                            col: dt.col,
                            span: dt.range,
                            ty,
                            used: false,
                            is_param: false,
                            scope_depth: depth,
                        });
                    }
                }
                i = if has_eq { k + 1 } else { k };
                continue;
            }
            (Tok::Keyword, "function") => {
                // Non-local `function foo(a, b)` or anonymous `function(a, b)`
                let mut k = i + 1;
                while let Some(t) = toks.get(k) {
                    let s = &src[t.range.clone()];
                    if is_ident(t, src) || s == "." || s == ":" {
                        k += 1;
                    } else {
                        break;
                    }
                }
                let mut param_toks = Vec::new();
                if toks.get(k).is_some_and(|t| &src[t.range.clone()] == "(") {
                    k += 1;
                    let mut colon_skip = false;
                    let mut pd = 0i32;
                    while let Some(pt) = toks.get(k) {
                        let ps = &src[pt.range.clone()];
                        if ps == ")" && pd == 0 {
                            k += 1;
                            break;
                        }
                        if ps == "(" || ps == "{" || ps == "<" {
                            pd += 1;
                        } else if ps == ")" || ps == "}" || ps == ">" {
                            pd = (pd - 1).max(0);
                        } else if ps == "," && pd == 0 {
                            colon_skip = false;
                        } else if ps == ":" && pd == 0 {
                            colon_skip = true;
                        } else if !colon_skip && pd == 0 && is_ident(pt, src) {
                            param_toks.push(pt.clone());
                        }
                        k += 1;
                    }
                }
                block_stack.push((BlockKind::Block, false));
                let depth = scopes.len() + 1;
                let mut fn_scope = Vec::new();
                // Method syntax `function T:m(...)` implicitly binds `self`.
                if toks.get(i + 1..k).is_some_and(|sl| sl.iter().any(|t| &src[t.range.clone()] == ":")) {
                    fn_scope.push(LocalBinding {
                        name: "self".into(),
                        line: tok.line,
                        col: tok.col,
                        span: tok.range.clone(),
                        ty: VarType::Unknown,
                        used: true,
                        is_param: true,
                        scope_depth: depth,
                    });
                }
                for pt in param_toks {
                    let pn = src[pt.range.clone()].to_string();
                    fn_scope.push(LocalBinding {
                        name: pn,
                        line: pt.line,
                        col: pt.col,
                        span: pt.range,
                        ty: VarType::Unknown,
                        used: false,
                        is_param: true,
                        scope_depth: depth,
                    });
                }
                scopes.push(fn_scope);
                i = k;
                if toks.get(i).is_some_and(|t| &src[t.range.clone()] == ":") {
                    in_type_annotation = true;
                    type_brace_depth = 0;
                    i += 1;
                }
                continue;
            }
            (Tok::Keyword, "for") => {
                // `for i = 1, 10 do` or `for k, v in pairs(t) do`
                let mut vars = Vec::new();
                let mut k = i + 1;
                while let Some(vt) = toks.get(k) {
                    if !is_ident(vt, src) {
                        break;
                    }
                    vars.push(vt.clone());
                    k += 1;
                    if toks.get(k).is_some_and(|t| &src[t.range.clone()] == ":") {
                        k += 2;
                    }
                    if toks.get(k).is_some_and(|t| &src[t.range.clone()] == ",") {
                        k += 1;
                    } else {
                        break;
                    }
                }
                // Pre-register loop variables in the current scope until `do`
                // opens the loop block (simplest clean lexical match).
                let depth = scopes.len();
                if let Some(frame) = scopes.last_mut() {
                    for vt in vars {
                        let vn = src[vt.range.clone()].to_string();
                        frame.push(LocalBinding {
                            name: vn,
                            line: vt.line,
                            col: vt.col,
                            span: vt.range,
                            ty: VarType::Unknown,
                            used: false,
                            is_param: true,
                            scope_depth: depth,
                        });
                    }
                }
                i = k;
                continue;
            }
            _ => {}
        }

        // Identifier reference & member chain validation!
        if is_ident(tok, src) {
            // Skip table constructor keys (`{ Cover = 0.85 }`)
            let in_table = matches!(block_stack.last(), Some((BlockKind::Table, _)));
            let is_table_key = in_table
                && toks.get(i + 1).is_some_and(|t| &src[t.range.clone()] == "=");
            // Skip if preceded by `.` or `:` (handled by chain below)
            let after_member = i > 0
                && matches!(&src[toks[i - 1].range.clone()], "." | ":");
            if is_table_key || after_member {
                i += 1;
                continue;
            }

            // Mark local as used, or flag undefined global!
            if let Some((si, bi)) = lookup_local(&scopes, w) {
                scopes[si][bi].used = true;
                let b = &scopes[si][bi];
                hovers.push((
                    tok.range.clone(),
                    HoverInfo {
                        title: format!("local {}: {}", b.name, b.ty.label()),
                        detail: Some(format!("Defined at line {}", b.line)),
                        goto: Some(GotoTarget::Local { line: b.line, col: b.col }),
                    },
                ));
            } else if !globals_set.contains(w) && !type_names.contains(w) && !is_type_keyword(w) {
                // Only flag as undefined global if it isn't being assigned as a new global (`foo = 1`).
                let is_assign = toks.get(i + 1).is_some_and(|t| &src[t.range.clone()] == "=");
                if !is_assign {
                    diags.push(ScriptDiag {
                        severity: DiagSeverity::Warning,
                        line: tok.line,
                        col: tok.col,
                        end_line: tok.line,
                        end_col: tok.col + w.len(),
                        message: format!("Unknown global '{w}'"),
                    });
                }
            } else if let Some((params, ret)) = builtin_signature(w) {
                hovers.push((
                    tok.range.clone(),
                    HoverInfo {
                        title: format!("{w}({}) -> {ret}", params.join(", ")),
                        detail: Some("Luau / Roblox global".into()),
                        goto: None,
                    },
                ));
            }

            // Walk member chain `root.A.B:C(...)` and validate against Reflection + live DOM!
            let (mut cur, _) = resolve_root_type(w, &scopes);
            let mut j = i + 1;
            while let Some(op) = toks.get(j) {
                let ops = &src[op.range.clone()];
                if ops != "." && ops != ":" {
                    break;
                }
                let Some(mem) = toks.get(j + 1) else { break };
                if !is_ident(mem, src) {
                    break;
                }
                let mname = &src[mem.range.clone()];
                let next_is_call = toks.get(j + 2).is_some_and(|t| {
                    matches!(&src[t.range.clone()], "(" | "{") || t.kind == Tok::Str
                });
                let str_arg = if toks.get(j + 2).is_some_and(|t| &src[t.range.clone()] == "(") {
                    toks.get(j + 3)
                        .filter(|t| t.kind == Tok::Str)
                        .and_then(|t| unquote_string(&src[t.range.clone()]))
                } else {
                    None
                };

                let next_cur = match &cur {
                    VarType::Instance { class, dom_ref } => {
                        if ops == ":" {
                            if let Some((owner_cls, m)) = api.and_then(|a| api_find_member(a, class, mname)) {
                                if m.deprecated {
                                    diags.push(ScriptDiag {
                                        severity: DiagSeverity::Warning,
                                        line: mem.line,
                                        col: mem.col,
                                        end_line: mem.line,
                                        end_col: mem.col + mname.len(),
                                        message: format!("'{class}:{mname}' is deprecated"),
                                    });
                                }
                                let sig = builtin_signature(mname)
                                    .map(|(ps, ret)| format!("{owner_cls}:{mname}({}) -> {ret}", ps.join(", ")))
                                    .unwrap_or_else(|| format!("{owner_cls}:{mname}()"));
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title: sig,
                                        detail: Some(format!("{} on {owner_cls}", m.kind.label())),
                                        goto: None,
                                    },
                                ));
                            } else if api.is_some() && class != "Instance" {
                                diags.push(ScriptDiag {
                                    severity: DiagSeverity::Warning,
                                    line: mem.line,
                                    col: mem.col,
                                    end_line: mem.line,
                                    end_col: mem.col + mname.len(),
                                    message: format!("Method '{mname}' not found on '{class}'"),
                                });
                            }
                            match mname {
                                "GetService" | "FindService" => str_arg
                                    .map(|svc| VarType::Instance {
                                        class: svc.to_string(),
                                        dom_ref: dom.and_then(|d| dom_find_service(d, svc)),
                                    })
                                    .unwrap_or(VarType::Unknown),
                                "WaitForChild" | "FindFirstChild" => {
                                    if let (Some(cname), Some(d), Some(pr)) = (str_arg, dom, *dom_ref) {
                                        if let Some((cr, ccls)) = dom_find_child(d, pr, cname) {
                                            VarType::Instance { class: ccls, dom_ref: Some(cr) }
                                        } else {
                                            VarType::Instance { class: "Instance".into(), dom_ref: None }
                                        }
                                    } else {
                                        VarType::Instance { class: "Instance".into(), dom_ref: None }
                                    }
                                }
                                "FindFirstChildOfClass" | "FindFirstChildWhichIsA" => str_arg
                                    .map(|cls| VarType::Instance { class: cls.to_string(), dom_ref: None })
                                    .unwrap_or(VarType::Unknown),
                                "Clone" => cur.clone(),
                                _ => VarType::Unknown,
                            }
                        } else {
                            // Dot access `base.Member`
                            if mname == "Parent" {
                                let parent_ref = dom.and_then(|d| dom_ref.and_then(|r| d.get_by_ref(r).map(|i| i.parent())));
                                let parent_cls = dom
                                    .and_then(|d| parent_ref.and_then(|p| d.get_by_ref(p)))
                                    .map(|i| i.class.to_string())
                                    .unwrap_or_else(|| "Instance".into());
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title: format!("{class}.Parent: {parent_cls}"),
                                        detail: Some("property on Instance".into()),
                                        goto: parent_ref.map(GotoTarget::Instance),
                                    },
                                ));
                                VarType::Instance { class: parent_cls, dom_ref: parent_ref }
                            } else if let Some((owner_cls, m)) = api.and_then(|a| api_find_member(a, class, mname)) {
                                if m.deprecated {
                                    diags.push(ScriptDiag {
                                        severity: DiagSeverity::Warning,
                                        line: mem.line,
                                        col: mem.col,
                                        end_line: mem.line,
                                        end_col: mem.col + mname.len(),
                                        message: format!("'{class}.{mname}' is deprecated"),
                                    });
                                }
                                let vc_str = m.value_class.as_deref().unwrap_or(m.kind.label());
                                let child_ref = dom.and_then(|d| dom_ref.and_then(|pr| dom_find_child(d, pr, mname).map(|(r, _)| r)));
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title: format!("{owner_cls}.{mname}: {vc_str}"),
                                        detail: Some(format!("{} on {owner_cls}", m.kind.label())),
                                        goto: child_ref.map(GotoTarget::Instance),
                                    },
                                ));
                                if let Some(vc) = &m.value_class {
                                    VarType::Instance { class: vc.clone(), dom_ref: child_ref }
                                } else {
                                    VarType::Unknown
                                }
                            } else if let (Some(d), Some(pr)) = (dom, *dom_ref) {
                                if let Some((cr, ccls)) = dom_find_child(d, pr, mname) {
                                    let is_script = matches!(ccls.as_str(), "Script" | "LocalScript" | "ModuleScript");
                                    hovers.push((
                                        mem.range.clone(),
                                        HoverInfo {
                                            title: format!("{mname}: {ccls}"),
                                            detail: Some(format!("Child of {class}")),
                                            goto: Some(if is_script {
                                                GotoTarget::Script(cr)
                                            } else {
                                                GotoTarget::Instance(cr)
                                            }),
                                        },
                                    ));
                                    VarType::Instance { class: ccls, dom_ref: Some(cr) }
                                } else {
                                    let parent_name = d.get_by_ref(pr).map(|p| p.name.as_str()).unwrap_or(class);
                                    diags.push(ScriptDiag {
                                        severity: DiagSeverity::Warning,
                                        line: mem.line,
                                        col: mem.col,
                                        end_line: mem.line,
                                        end_col: mem.col + mname.len(),
                                        message: format!("Key '{mname}' not found in '{parent_name}' ({class})"),
                                    });
                                    VarType::Unknown
                                }
                            } else {
                                VarType::Unknown
                            }
                        }
                    }
                    VarType::EnumRoot if ops == "." => {
                        if let Some(a) = api {
                            if !a.enums.contains_key(mname) {
                                diags.push(ScriptDiag {
                                    severity: DiagSeverity::Warning,
                                    line: mem.line,
                                    col: mem.col,
                                    end_line: mem.line,
                                    end_col: mem.col + mname.len(),
                                    message: format!("Unknown Enum '{mname}'"),
                                });
                            } else {
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title: format!("Enum.{mname}"),
                                        detail: Some("Roblox Enum".into()),
                                        goto: None,
                                    },
                                ));
                            }
                        }
                        VarType::EnumType(mname.to_string())
                    }
                    VarType::EnumType(en) if ops == "." => {
                        if let Some(items) = api.and_then(|a| a.enums.get(en)) {
                            if let Some((_, val)) = items.iter().find(|(n, _)| n == mname) {
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title: format!("Enum.{en}.{mname} = {val}"),
                                        detail: Some("EnumItem".into()),
                                        goto: None,
                                    },
                                ));
                            } else {
                                diags.push(ScriptDiag {
                                    severity: DiagSeverity::Warning,
                                    line: mem.line,
                                    col: mem.col,
                                    end_line: mem.line,
                                    end_col: mem.col + mname.len(),
                                    message: format!("Unknown Enum.{en} item '{mname}'"),
                                });
                            }
                        }
                        VarType::Unknown
                    }
                    VarType::Library(lib) if ops == "." => {
                        if let Some(members) = library_members(lib) {
                            if !members.contains(&mname) {
                                diags.push(ScriptDiag {
                                    severity: DiagSeverity::Warning,
                                    line: mem.line,
                                    col: mem.col,
                                    end_line: mem.line,
                                    end_col: mem.col + mname.len(),
                                    message: format!("Unknown member '{lib}.{mname}'"),
                                });
                            } else {
                                let full = format!("{lib}.{mname}");
                                let title = builtin_signature(&full)
                                    .map(|(ps, ret)| format!("{full}({}) -> {ret}", ps.join(", ")))
                                    .unwrap_or(full);
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title,
                                        detail: Some(format!("Luau {lib} library")),
                                        goto: None,
                                    },
                                ));
                            }
                        }
                        VarType::Unknown
                    }
                    VarType::Datatype(dt) if ops == "." => {
                        if let Some(members) = datatype_members(dt) {
                            if !members.contains(&mname) {
                                diags.push(ScriptDiag {
                                    severity: DiagSeverity::Warning,
                                    line: mem.line,
                                    col: mem.col,
                                    end_line: mem.line,
                                    end_col: mem.col + mname.len(),
                                    message: format!("Unknown constructor/member '{dt}.{mname}'"),
                                });
                            } else {
                                let full = format!("{dt}.{mname}");
                                let title = builtin_signature(&full)
                                    .map(|(ps, ret)| format!("{full}({}) -> {ret}", ps.join(", ")))
                                    .unwrap_or(full);
                                hovers.push((
                                    mem.range.clone(),
                                    HoverInfo {
                                        title,
                                        detail: Some(format!("Roblox {dt}")),
                                        goto: None,
                                    },
                                ));
                            }
                        }
                        if *dt == "Instance" && mname == "new" {
                            if let Some(cls) = str_arg {
                                VarType::Instance { class: cls.to_string(), dom_ref: None }
                            } else {
                                VarType::Unknown
                            }
                        } else {
                            VarType::Unknown
                        }
                    }
                    _ => VarType::Unknown,
                };

                cur = next_cur;
                j += 2;
                if next_is_call && toks.get(j).is_some_and(|t| &src[t.range.clone()] == "(") {
                    // Don't skip the arguments themselves — break out so identifiers
                    // inside the call arguments get analyzed too!
                    break;
                }
            }
            i += 1;
            continue;
        }

        i += 1;
    }

    // Flush remaining top-level scope for unused locals & symbol table.
    while !scopes.is_empty() {
        pop_scope(&mut scopes, &mut all_symbols, &mut diags, src.len());
    }

    diags.sort_by_key(|d| (d.line, d.col, matches!(d.severity, DiagSeverity::Warning)));
    diags.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.message == b.message);

    AnalysisResult { diags, symbols: all_symbols, hovers }
}

// ------------------------------------------------------------------ signature help

/// Computes active call signature help when the caret is inside `foo(a, |`.
pub fn signature_help_at(
    src: &str,
    cursor_byte: usize,
    analysis: &AnalysisResult,
) -> Option<SignatureHelp> {
    let before = &src[..cursor_byte.min(src.len())];
    let bytes = before.as_bytes();
    let mut depth = 0i32;
    let mut active_param = 0usize;
    let mut open_paren = None;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' | b'}' | b']' => depth += 1,
            b'(' => {
                if depth == 0 {
                    open_paren = Some(i);
                    break;
                }
                depth -= 1;
            }
            b'{' | b'[' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            b',' if depth == 0 => active_param += 1,
            b'\n' if depth == 0 && bytes.len().saturating_sub(i) > 240 => break,
            _ => {}
        }
    }
    let open = open_paren?;
    let mut end = open;
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    let mut start = end;
    while start > 0 {
        let c = bytes[start - 1];
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':') {
            start -= 1;
        } else {
            break;
        }
    }
    let callee = &before[start..end];
    if callee.is_empty() {
        return None;
    }

    // 1. Exact builtin or method name
    if let Some((ps, ret)) = builtin_signature(callee) {
        return Some(SignatureHelp {
            callee: callee.to_string(),
            params: ps.iter().map(|s| (*s).to_string()).collect(),
            active_param,
            ret: Some(ret.to_string()),
        });
    }
    if let Some(method) = callee.rsplit_once(':').or_else(|| callee.rsplit_once('.')).map(|(_, m)| m) {
        if let Some((ps, ret)) = builtin_signature(method) {
            return Some(SignatureHelp {
                callee: callee.to_string(),
                params: ps.iter().map(|s| (*s).to_string()).collect(),
                active_param,
                ret: Some(ret.to_string()),
            });
        }
    }
    // 2. Local function in current script
    let bare = callee.rsplit(['.', ':']).next().unwrap_or(callee);
    if let Some(sym) = analysis.symbols.iter().find(|s| s.name == bare && s.params.is_some()) {
        return Some(SignatureHelp {
            callee: sym.name.clone(),
            params: sym.params.clone().unwrap_or_default(),
            active_param,
            ret: None,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    #[test]
    fn catches_missing_datamodel_children_unused_locals_and_unknown_globals() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let ws = dom.insert(root, InstanceBuilder::new("Workspace").with_name("Workspace"));
        let _terrain = dom.insert(ws, InstanceBuilder::new("Terrain").with_name("Terrain"));
        let rs = dom.insert(root, InstanceBuilder::new("ReplicatedStorage").with_name("ReplicatedStorage"));
        let _ = rs;
        let sg = dom.insert(root, InstanceBuilder::new("StarterGui").with_name("StarterGui"));
        let scr = dom.insert(sg, InstanceBuilder::new("Script").with_name("Script"));

        let src = r#"
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Players = game:GetService("Players")
local Player = Players.LocalPlayer
local Weather = require(ReplicatedStorage.Modules.Weather)
local function StartRain(Settings)
    workspace.Terrain.Clouds.Cover = 0.85
    workspace.DefaultAmbience:Stop()
    unknownGlobalCall()
end
StartRain(Weather)
script.Main:Destroy()
"#;
        let res = analyze_script(src, "StarterGui.Script", Some(&dom), Some(scr));
        let msgs: Vec<&str> = res.diags.iter().map(|d| d.message.as_str()).collect();
        assert!(msgs.iter().any(|m| m.contains("Modules") && m.contains("ReplicatedStorage")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("Clouds")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("DefaultAmbience")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("Main")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("Unused local variable 'Player'")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("Unknown global 'unknownGlobalCall'")), "{msgs:?}");

        let typed = analyze_script(
            concat!(
                "type Row = {\n",
                "    subName: string,\n",
                "    stepGet: () -> number,\n",
                "    stepDelta: (number) -> (),\n",
                "    subRows: {string},\n",
                "}\n",
                "local Threads = {} :: {Actor}\n",
                "print(Threads)\n",
            ),
            "StarterGui.Typed",
            Some(&dom),
            Some(scr),
        );
        assert!(typed.diags.is_empty(), "expected no false warnings on type cast or arrow type: {:?}", typed.diags);
    }

    #[test]
    fn signature_help_tracks_active_parameter() {
        let src = "local x = UDim2.new(0.5, 10, ";
        let res = analyze_script(src, "S", None, None);
        let sig = signature_help_at(src, src.len(), &res).expect("signature");
        assert_eq!(sig.callee, "UDim2.new");
        assert_eq!(sig.active_param, 2);
        assert_eq!(sig.params.len(), 4);
    }
}

# luau0-src, rustudio patches

`luau/` is Luau (MIT, `LICENSE`). rustudio's changes are marked
`rustudio:` in the source.

## lua_hostcall (2026-11-09)

`luau/VM/include/lua.h`, `luau/VM/src/ldo.cpp`: a new
`lua_hostcall(L, delta)` adds `delta` (+1 to enter, −1 to leave) to the
thread's C-call depth.

Why: rustudio's fast paths for engine methods (`src/cmeta.rs`) run their
own code directly inside a C function that has a continuation. Luau
would count a Lua call made from there as yieldable, so a script `pcall`
inside it could yield and schedule a re-entry the host isn't ready for.
Marking that stretch as a host call makes Lua called from it never
yieldable, as from an ordinary C function.

## luau_load reports errors raised while loading (2026-12-02)

`luau/VM/src/lvmload.cpp`: an error raised inside the loader other than
out-of-memory (malformed bytecode, e.g. a constant table keyed by a nil
constant: "table index is nil") makes `luau_load` fail with
`"<chunk>: <message>"`, the stack as it was plus that message.

Why: upstream asserts only OOM can happen there and, in a release build,
returns success with the error string where the closure should be.
mlua's native-code compile then read the string as a closure and
segfaulted in `Luau::CodeGen::compileInternal`; without native code the
"function" was a string. Seen with a game's LocalScript whose
bytecode had been through a lossy UTF-8 conversion.

## Earlier patches

Also marked `rustudio:`: `lua_setcfunctionname` (a C closure's debug
name), `lua_getinfoscript` (lua_getinfo as scripts see it: engine
`=rustudio.*` closures read as C functions), and `getfenv` never handing a
script the host's own globals table (`lbaselib.cpp`).

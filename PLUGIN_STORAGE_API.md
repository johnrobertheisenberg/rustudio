# PluginStorage

Persistent, per-plugin storage for RusTudio.

`PluginStorage` extends the `Plugin` class with methods for saving and retrieving data across editor sessions and places. Plugins can store preferences, structured data, binary buffers, and reusable Instance hierarchies without manually converting them to JSON or Base64.

Storage is scoped to the plugin and the active account. Installed plugins retain their data across updates to the same asset ID. Local plugins retain their data as long as their source identity remains unchanged.

> [!NOTE]
> PluginStorage is a RusTudio-specific extension, not a separate service or class in the Roblox Engine API. Existing `Plugin:SetSetting()` and `Plugin:GetSetting()` methods remain available and use a separate storage system.

## Summary

### Methods

| Method | Return type | Description |
| --- | --- | --- |
| [`SetStorage(key, value)`](#setstorage) | `()` | Stores or replaces a value. |
| [`SetStorageAsync(key, value)`](#setstorageasync) | `()` | Stores or replaces a value. **Yields.** |
| [`GetStorage(key)`](#getstorage) | `any` | Retrieves a stored value. |
| [`GetStorageAsync(key)`](#getstorageasync) | `any` | Retrieves a stored value. **Yields.** |
| [`RemoveStorage(key)`](#removestorage) | `()` | Removes an entry. |
| [`RemoveStorageAsync(key)`](#removestorageasync) | `()` | Removes an entry. **Yields.** |
| [`GetStorageKeys()`](#getstoragekeys) | `{string}` | Returns all stored keys. |
| [`GetStorageKeysAsync()`](#getstoragekeysasync) | `{string}` | Returns all stored keys. **Yields.** |
| [`ClearStorage()`](#clearstorage) | `()` | Removes all entries for the plugin. |
| [`ClearStorageAsync()`](#clearstorageasync) | `()` | Removes all entries for the plugin. **Yields.** |

**Properties:** None added.  
**Events:** None added.  
**Context:** RusTudio plugin scripts.

### Contents

- [Getting started](#getting-started)
- [Method reference](#method-reference)
- [Supported data types](#supported-data-types)
- [Code samples](#code-samples)
- [Limits and errors](#limits-and-errors)
- [Execution and persistence](#execution-and-persistence)

## Getting started

Use the `plugin` object supplied to plugin scripts. No additional service or module is required. The following example saves a preference from a toolbar button and retrieves it on demand.

```lua
local toolbar = plugin:CreateToolbar("Storage Example")
local save = toolbar:CreateButton("Save", "Save preference", "")
local load = toolbar:CreateButton("Load", "Load preference", "")

save.Click:Connect(function()
    plugin:SetStorageAsync("gridSize", 4)
    print("Preference saved")
end)

load.Click:Connect(function()
    local gridSize = plugin:GetStorageAsync("gridSize")
    if gridSize ~= nil then
        print("Grid size:", gridSize)
    end
end)
```

Click **Save**, restart RusTudio, and click **Load** to check persistence. Async methods must be called from a yieldable context, such as a toolbar click handler. They return their results directly; no promise is required.

## Method reference

Signatures use `Plugin` to denote the class and `plugin` in executable examples. The `any` type is restricted to the [supported data types](#supported-data-types). All keys are case-sensitive UTF-8 strings containing 1–256 bytes.

### SetStorage

*Plugin context · Synchronous*

```luau
Plugin:SetStorage(key: string, value: any): ()
```

Serializes a value and saves it under `key`. An existing entry is replaced. Passing `nil` removes the entry. The stored value is a snapshot, not a live reference. This method can block the editor during disk I/O.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to write. |
| `value` | `any` | Supported value to store, or `nil` to remove the entry. |

**Returns:** `()` — No return values.

#### Example

```lua
plugin:SetStorage("preferences", {
    enabled = true,
    gridSize = 4,
})
```

---

### SetStorageAsync

*Plugin context · Yields*

```luau
Plugin:SetStorageAsync(key: string, value: any): ()
```

Stores a snapshot in the same namespace as [`SetStorage()`](#setstorage). Disk I/O runs on a background worker, and the calling coroutine may yield until the operation completes. Serialization still runs on the editor thread. Prefer this method for interactive plugins.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to write. |
| `value` | `any` | Supported value to store, or `nil` to remove the entry. |

**Returns:** `()` — No meaningful return value (the current async wrapper returns `nil`).

#### Example

```lua
local part = Instance.new("Part")
part.Name = "Template"
part.Size = Vector3.new(4, 2, 4)
part.Anchored = true

plugin:SetStorageAsync("template", part)
part:Destroy()
```

---

### GetStorage

*Plugin context · Synchronous*

```luau
Plugin:GetStorage(key: string): any
```

Reads and reconstructs a previously saved value. Returns `nil` if the key does not exist. Corrupted data raises an error. Changing a returned table, buffer, or Instance does not update the stored snapshot.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to read. |

**Returns:** `any` — The stored value, or `nil` if absent.

#### Example

```lua
local preferences = plugin:GetStorage("preferences")
if preferences ~= nil then
    print(preferences.gridSize)
end
```

---

### GetStorageAsync

*Plugin context · Yields*

```luau
Plugin:GetStorageAsync(key: string): any
```

Retrieves a value from the same storage used by [`GetStorage()`](#getstorage). Disk I/O runs on a background worker. Deserialization and Instance reconstruction remain on the editor thread. Each retrieval of an Instance creates a new, detached hierarchy.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to read. |

**Returns:** `any` — The stored value, or `nil` if absent.

#### Example

```lua
local part = plugin:GetStorageAsync("template")
if part then
    part.Parent = workspace
end
```

---

### RemoveStorage

*Plugin context · Synchronous*

```luau
Plugin:RemoveStorage(key: string): ()
```

Removes one stored entry. If the entry does not exist, the operation has no effect. Legacy plugin settings are not affected.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to remove. |

**Returns:** `()` — No return values.

#### Example

```lua
plugin:RemoveStorage("preferences")
assert(plugin:GetStorage("preferences") == nil)
```

---

### RemoveStorageAsync

*Plugin context · Yields*

```luau
Plugin:RemoveStorageAsync(key: string): ()
```

Removes an entry and may yield until the disk operation completes. Removing a missing key has no effect.

**Parameters**

| Name | Type | Description |
| --- | --- | --- |
| `key` | `string` | Identifier of the entry to remove. |

**Returns:** `()` — No meaningful return value (the current async wrapper returns `nil`).

#### Example

```lua
plugin:RemoveStorageAsync("cache")
assert(plugin:GetStorageAsync("cache") == nil)
```

---

### GetStorageKeys

*Plugin context · Synchronous*

```luau
Plugin:GetStorageKeys(): {string}
```

Returns the stored keys without loading their associated values. The current implementation returns keys in lexicographic order.

**Parameters:** None.

**Returns:** `{string}` — An array of keys, or an empty array.

#### Example

```lua
for _, key in ipairs(plugin:GetStorageKeys()) do
    print(key)
end
```

---

### GetStorageKeysAsync

*Plugin context · Yields*

```luau
Plugin:GetStorageKeysAsync(): {string}
```

Lists stored keys using background disk I/O. The current implementation returns keys in lexicographic order. Useful for refreshing a library or cache browser without a synchronous index read.

**Parameters:** None.

**Returns:** `{string}` — An array of keys, or an empty array.

#### Example

```lua
local keys = plugin:GetStorageKeysAsync()
print("Saved entries:", #keys)
```

---

### ClearStorage

*Plugin context · Synchronous*

```luau
Plugin:ClearStorage(): ()
```

Removes every entry in the calling plugin's storage namespace. Does not clear legacy settings or other plugins' namespaces.

**Parameters:** None.

**Returns:** `()` — No return values.

> [!WARNING]
> This operation is destructive. Obtain user confirmation before clearing storage in production tools.

#### Example

```lua
-- Only run in a disposable test plugin.
plugin:ClearStorage()
assert(#plugin:GetStorageKeys() == 0)
```

---

### ClearStorageAsync

*Plugin context · Yields*

```luau
Plugin:ClearStorageAsync(): ()
```

Removes every stored entry in the calling plugin's namespace and may yield until the disk operation completes. Like [`ClearStorage()`](#clearstorage), this operation is destructive.

**Parameters:** None.

**Returns:** `()` — No meaningful return value (the current async wrapper returns `nil`).

#### Example

```lua
-- Only run in a disposable test plugin.
plugin:ClearStorageAsync()
assert(#plugin:GetStorageKeysAsync() == 0)
```

## Supported data types

| Type | Example | Representation |
| --- | --- | --- |
| `string` | `"Hello"` | Raw bytes, including non-UTF-8 strings. |
| `number` | `42`, `3.14` | JSON; finite numbers only. |
| `boolean` | `false` | JSON. |
| `table` | `{enabled = true, sizes = {1, 2}}` | JSON-compatible nested arrays or dictionaries. |
| `buffer` | `buffer.create(1024)` | Raw binary. |
| `Instance` | `Instance.new("Part")` | Binary RBXM snapshot. |
| `{Instance}` | `{partA, partB}` | Binary RBXM snapshot with multiple roots. |
| `nil` | `nil` | Removes an entry when supplied to a setter. |

Tables must use string keys or dense, positive integer indices, not a mixture. Cycles, sparse arrays, nested buffers, nested Instances and non-UTF-8 strings inside JSON tables are unsupported. Metatables and shared table identity are not preserved.

Standalone engine datatypes (`Vector3`, `CFrame`, `Color3`, etc.), functions and threads are not supported. Encode engine datatypes explicitly as tables of supported values, or store them as properties of an Instance.

Instance arrays must be nonempty, dense and contain distinct, nonoverlapping roots. DataModel, services, Plugin objects and destroyed Instances cannot be stored. Instance properties and descendants are preserved to the extent supported by the RBXM serializer; references outside the stored hierarchy are not guaranteed to survive.

## Code samples

### Saving a reusable model from the Explorer

This example provides two toolbar actions: one stores the current selection, the other inserts a fresh copy into the current place. Select a single Part or Model before clicking Save.

```lua
local Selection = game:GetService("Selection")
local toolbar = plugin:CreateToolbar("Model Library")
local save = toolbar:CreateButton("Save Model", "Save selected model", "")
local insert = toolbar:CreateButton("Insert Model", "Insert saved model", "")
local KEY = "library:model"

save.Click:Connect(function()
    local selected = Selection:Get()
    if #selected ~= 1 then
        warn("Select exactly one object in Explorer.")
        return
    end

    local object = selected[1]
    if not (object:IsA("Model") or object:IsA("BasePart")) then
        warn("Select a Model or BasePart.")
        return
    end

    local ok, err = pcall(function()
        plugin:SetStorageAsync(KEY, object)
    end)
    if ok then
        print("Saved:", object.Name)
    else
        warn(err)
    end
end)

insert.Click:Connect(function()
    local ok, object = pcall(function()
        return plugin:GetStorageAsync(KEY)
    end)
    if not ok then
        warn(object)
        return
    end
    if not object then
        warn("No saved model.")
        return
    end

    object.Parent = workspace
    Selection:Set({object})
    print("Inserted:", object.Name)
end)
```

The inserted object is independent of the original and the stored snapshot. Save again to replace the stored version. Destroy retrieved Instances if you do not intend to use them.

### Storing multiple Instances

```lua
local a = Instance.new("Part")
a.Name = "First"
local b = Instance.new("Part")
b.Name = "Second"

plugin:SetStorageAsync("parts", {a, b})
a:Destroy()
b:Destroy()

local parts = plugin:GetStorageAsync("parts")
if parts then
    for _, part in ipairs(parts) do
        part.Parent = workspace
    end
end
```

### Saving binary data

Buffers are stored as raw bytes and do not require Base64 encoding.

```lua
local original = buffer.create(1024 * 1024)
buffer.writeu32(original, 0, 123456)

plugin:SetStorageAsync("binary", original)
local restored = plugin:GetStorageAsync("binary")

assert(typeof(restored) == "buffer")
assert(buffer.tostring(restored) == buffer.tostring(original))
```

### Reading preferences with defaults

```lua
local enabled = plugin:GetStorageAsync("enabled")
if enabled == nil then
    enabled = true
end

-- Explicit nil check preserves a stored false value.
print("Enabled:", enabled)
```

### Compatibility with official Roblox Studio

For simple settings shared by a cross-editor plugin, detect the extension and fall back to the legacy API. This does not migrate existing settings or provide Instance/buffer support on official Roblox Studio.

```lua
local ok, supported = pcall(function()
    return type(plugin.SetStorageAsync) == "function"
end)

if ok and supported then
    plugin:SetStorageAsync("enabled", true)
else
    plugin:SetSetting("enabled", true)
end
```

## Limits and errors

### Limits

| Resource | Limit |
| --- | ---: |
| Logical encoded data per plugin | 50 MiB (52,428,800 bytes) |
| Keys per plugin | 4,096 |
| Key length | 1–256 UTF-8 bytes |
| Serialized index | 4 MiB |
| JSON nesting depth | 32 (root at depth 0) |
| Serialization node budget | 100,000 |
| Pending async operations | 8 per process |

These are current implementation limits. The quota measures logical encoded data, not actual disk allocation; internal serialization budgets can reject values before the overall quota is reached.

### Error prefixes

Storage methods raise errors rather than returning success flags. The following stable textual prefixes identify storage-specific errors. Underlying Lua or engine libraries may also raise errors.

| Prefix | Description |
| --- | --- |
| `StorageFull` | Quota, entry limit, or serialization budget exceeded. |
| `Corrupted` | Invalid index, unsupported schema, missing or invalid blob. |
| `UnsupportedType` | Invalid key, value type or Instance structure. |
| `PermissionDenied` | Plugin identity, account, path or uninstall authorization failed. |
| `StorageIO` | Filesystem or worker failure. |
| `StorageBusy` | Too many pending async operations. |

```lua
local ok, result = pcall(function()
    return plugin:GetStorageAsync("preferences")
end)

if not ok then
    if string.find(tostring(result), "StorageBusy", 1, true) then
        warn("Storage is busy. Try again later.")
    else
        warn("Storage error:", result)
    end
else
    print(result)
end
```

## Execution and persistence

### Synchronous vs. asynchronous methods

Both variants operate on the same namespace and format. Async methods perform disk I/O on a background worker and may yield the calling coroutine. Serialization, deserialization and access to the live DOM remain on the editor thread; large Instance trees may still cause stalls. Calls can take multiple frames to complete.

Await dependent operations in sequence. Concurrent calls do not have guaranteed execution order. Pending jobs are bounded, disk transactions are serialized by an account-wide lock, and there is no automatic retry. Cancelling a coroutine does not necessarily cancel a write already in progress. Wait for writes to complete before closing the editor; avoid saving every frame.

### Storage lifecycle

| Action | Behavior |
| --- | --- |
| Close and reopen a place/editor | Storage is designed to persist independently of the place. |
| Update an installed plugin | Data is retained for the same asset ID. |
| Disable or unload a plugin | Data is retained. |
| Uninstall an installed cloud plugin | Its storage directory is removed with the plugin. |
| Move or rename a local plugin | Its path-based identity can change. |
| Manually delete a local plugin file | Automatic storage cleanup is not provided. |

Storage uses a versioned JSON index and separate BLAKE3-addressed binary blobs. Writes use temporary files and atomic replacement; integrity checks detect invalid data. This is not encrypted storage. Namespace ownership checks do not turn the shared plugin VM into a security sandbox. Do not store secrets.

## Availability and validation

The synchronous methods require the PluginStorage implementation; the asynchronous methods require its performance extension. Availability in an official RusTudio release depends on whether these changes have been incorporated.

Manual logs supplied during development show successful synchronous write, read, remove and clear tests in two local plugins, and successful asynchronous key listing and saving in a template-library plugin. Full restart persistence, uninstall cleanup and all async methods have not been independently verified here. The samples above are usage examples, not an executed regression suite.

## See also

- [RusTudio](https://github.com/rustudio-org/rustudio)
- [Plugin class — Roblox Creator Hub](https://create.roblox.com/docs/reference/engine/classes/Plugin) (official Roblox API; does not include PluginStorage)

--- Per-project (`.graph.nvim.json`) and global (`graph.nvim.json`) config
--- persistence, normalization, pretty formatting, and named presets.

local paths = require("graph.paths")

local M = {}

local uv = vim.uv or vim.loop

local ENGINE_SECTIONS = {
    "physics",
    "camera",
    "ui",
    "theme",
    "filters",
    "groups",
}

local PLUGIN_SECTIONS = {
    "binary_path",
    "provider",
    "window",
    "live",
    "git",
    "edge_action",
    "path_quickfix",
    "lsp",
    "project",
    "obsidian",
    "symbols",
}

--- Returns `true` when `tbl` is a JSON-array-like list (`1..#tbl`).
---@param tbl table
---@return boolean
local function is_list(tbl)
    if vim.islist then
        return vim.islist(tbl)
    end
    return vim.tbl_islist(tbl)
end

--- Serializes a Lua value into deterministic 4-space indented JSON.
---@param val any
---@param indent? integer
---@return string
function M.encode_pretty(val, indent)
    indent = indent or 0
    local pad = string.rep("    ", indent)
    local inner_pad = string.rep("    ", indent + 1)

    if type(val) ~= "table" then
        return vim.json.encode(val)
    end

    if is_list(val) then
        if #val == 0 then
            return "[]"
        end
        local items = {}
        for _, v in ipairs(val) do
            table.insert(items, inner_pad .. M.encode_pretty(v, indent + 1))
        end
        return "[\n" .. table.concat(items, ",\n") .. "\n" .. pad .. "]"
    end

    local keys = {}
    for k in pairs(val) do
        if type(k) == "string" then
            table.insert(keys, k)
        end
    end
    table.sort(keys)
    if #keys == 0 then
        return "{}"
    end

    local lines = {}
    for _, k in ipairs(keys) do
        local encoded_k = vim.json.encode(k)
        local encoded_v = M.encode_pretty(val[k], indent + 1)
        table.insert(lines, inner_pad .. encoded_k .. ": " .. encoded_v)
    end
    return "{\n" .. table.concat(lines, ",\n") .. "\n" .. pad .. "}"
end

--- Returns the per-project config path (`<root>/.graph.nvim.json`).
---@param root string
---@return string
function M.path(root)
    local clean = root:gsub("\\", "/"):gsub("/+$", "")
    return clean .. "/.graph.nvim.json"
end

--- Returns the global user config path inside `stdpath("config")`.
---@return string
function M.global_path()
    return vim.fn.stdpath("config") .. "/graph.nvim.json"
end

--- Reads and decodes a JSON file into a table, returning `{}` if missing.
---@param path string|nil
---@return table
function M.read_json(path)
    if not path or path == "" then
        return {}
    end
    local stat = uv.fs_stat(path)
    if not stat or stat.type ~= "file" or stat.size == 0 then
        return {}
    end
    local fd = uv.fs_open(path, "r", 420)
    if not fd then
        return {}
    end
    local ok_read, data = pcall(uv.fs_read, fd, stat.size, 0)
    pcall(uv.fs_close, fd)
    if not ok_read or type(data) ~= "string" then
        return {}
    end
    local ok_dec, decoded = pcall(vim.json.decode, data)
    if ok_dec and type(decoded) == "table" then
        return decoded
    end
    vim.notify(
        "graph.nvim: ignoring invalid JSON in " .. path,
        vim.log.levels.WARN
    )
    return {}
end

--- Normalizes raw `.graph.nvim.json` / `graph.nvim.json` contents into a
--- partial `GraphConfig` overlay table.
---@param raw table|nil
---@return table
function M.normalize(raw)
    if type(raw) ~= "table" then
        return {}
    end
    local out = {}
    for _, key in ipairs(PLUGIN_SECTIONS) do
        if raw[key] ~= nil then
            out[key] = vim.deepcopy(raw[key])
        end
    end
    if type(raw.engine) == "table" then
        out.engine = vim.deepcopy(raw.engine)
    end
    for _, sec in ipairs(ENGINE_SECTIONS) do
        if raw[sec] ~= nil then
            out.engine = out.engine or {}
            out.engine[sec] = vim.deepcopy(raw[sec])
        end
    end
    return out
end

--- Like `normalize`, for the project's own file. It comes with whatever
--- repository was cloned, so it must not choose what gets executed.
---@param raw table|nil
---@return table
local function normalize_untrusted(raw)
    local out = M.normalize(raw)
    if out.binary_path ~= nil then
        out.binary_path = nil
        vim.notify(
            "graph.nvim: ignoring binary_path in .graph.nvim.json; "
                .. "set it in setup() or the global config",
            vim.log.levels.WARN
        )
    end
    return out
end

--- Loads layered external JSON overrides (`global < project < preset`).
---@param root string|nil
---@param preset_name? string
---@return table overlay, table raw_project
function M.load(root, preset_name)
    local global_raw = M.read_json(M.global_path())
    local proj_raw = root and M.read_json(M.path(root)) or {}

    local overlay = M.normalize(global_raw)
    overlay =
        vim.tbl_deep_extend("force", overlay, normalize_untrusted(proj_raw))

    if preset_name and preset_name ~= "" then
        local presets = proj_raw.presets or global_raw.presets
        local from_project = presets == proj_raw.presets
        local normalize = from_project and normalize_untrusted or M.normalize
        if
            type(presets) == "table"
            and type(presets[preset_name]) == "table"
        then
            overlay = vim.tbl_deep_extend(
                "force",
                overlay,
                normalize(presets[preset_name])
            )
        end
    end

    return overlay, proj_raw
end

--- Lists named presets defined in global and project configs.
---@param root string|nil
---@return string[]
function M.list_presets(root)
    local names = {}
    local seen = {}
    for _, raw in ipairs({
        M.read_json(M.global_path()),
        root and M.read_json(M.path(root)) or {},
    }) do
        if type(raw.presets) == "table" then
            for name in pairs(raw.presets) do
                if type(name) == "string" and not seen[name] then
                    seen[name] = true
                    table.insert(names, name)
                end
            end
        end
    end
    table.sort(names)
    return names
end

--- Persists engine and provider settings to project or global JSON config.
---@param scope string `"project"` or `"global"`.
---@param root string|nil
---@param payload table
---@param extra? table Optional top-level fields (`provider`, `obsidian`, etc.).
---@return string|nil saved_path, string|nil err
function M.save(scope, root, payload, extra)
    local target = scope == "global" and M.global_path()
        or (root and M.path(root) or nil)
    if not target then
        return nil, "no project root available for saving project config"
    end

    -- A cloned project's file may be a link to one of the user's own.
    if scope ~= "global" and not paths.is_inside(root, target) then
        return nil, target .. " is a link to outside the project"
    end

    local parent = vim.fn.fnamemodify(target, ":h")
    if parent and parent ~= "" then
        vim.fn.mkdir(parent, "p")
    end

    local existing = M.read_json(target)
    for _, sec in ipairs(ENGINE_SECTIONS) do
        if payload[sec] ~= nil then
            existing[sec] = payload[sec]
        end
    end
    if type(extra) == "table" then
        for k, v in pairs(extra) do
            existing[k] = v
        end
    end

    local text = M.encode_pretty(existing, 0) .. "\n"
    local fd, open_err = uv.fs_open(target, "w", 420)
    if not fd then
        return nil, tostring(open_err or ("failed to open " .. target))
    end
    uv.fs_write(fd, text, 0)
    uv.fs_close(fd)
    return target, nil
end

return M

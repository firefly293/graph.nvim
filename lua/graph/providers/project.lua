--- Built-in code project graph provider.
---
--- Discovers workspace files (via `git ls-files` with a pure `vim.uv`
--- fallback) and extracts inter-file dependency links across Rust, Lua,
--- JavaScript/TypeScript, Python, C/C++, Markdown, and Go.

local M = {
    name = "project",
}

local uv = vim.uv or vim.loop

local ROOT_MARKERS = {
    ".git",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    ".prettierrc",
}

local SCRIPT_EXTS = { "ts", "tsx", "js", "jsx", "mjs", "cjs" }

--- Normalizes slashes and resolves `.` / `..` segments in a relative path.
---@param path string
---@return string
local function normalize_path(path)
    local clean = path:gsub("\\", "/")
    local parts = {}
    for seg in clean:gmatch("[^/]+") do
        if seg == ".." then
            if #parts > 0 then
                table.remove(parts)
            end
        elseif seg ~= "." and seg ~= "" then
            table.insert(parts, seg)
        end
    end
    return table.concat(parts, "/")
end

--- Returns the parent directory of `rel_path`, or `""` at root.
---@param rel_path string
---@return string
local function dirname(rel_path)
    local dir = rel_path:match("^(.+)/[^/]+$")
    return dir or ""
end

--- Returns the filename component of `rel_path`.
---@param rel_path string
---@return string
local function basename(rel_path)
    return rel_path:match("([^/]+)$") or rel_path
end

--- Joins `base_dir` and `child`, returning a normalized relative path.
---@param base_dir string
---@param child string
---@return string
local function join_rel(base_dir, child)
    if base_dir == "" then
        return normalize_path(child)
    end
    return normalize_path(base_dir .. "/" .. child)
end

--- Returns lowercase extension (without dot) and stem for `rel_path`.
---@param rel_path string
---@return string ext, string stem
local function split_ext_stem(rel_path)
    local name = basename(rel_path)
    local stem, ext = name:match("^(.+)%.([^%.]+)$")
    if stem and ext then
        return ext:lower(), stem
    end
    return "", name
end

--- Converts a path to POSIX `/` separators and strips any trailing slash.
---@param path string
---@return string
local function norm_abs(path)
    local clean = path:gsub("\\", "/")
    if #clean > 1 then
        clean = clean:gsub("/+$", "")
    end
    return clean
end

--- Reads up to `max_bytes` from `abs_path`, returning `""` on failure.
---@param abs_path string
---@param max_bytes integer
---@return string
local function read_head(abs_path, max_bytes)
    local fd = uv.fs_open(abs_path, "r", 438)
    if not fd then
        return ""
    end
    local ok, data = pcall(uv.fs_read, fd, max_bytes, 0)
    pcall(uv.fs_close, fd)
    if ok and type(data) == "string" then
        return data
    end
    return ""
end

--- Builds a set lookup table from a list of strings.
---@param items string[]|nil
---@return table<string, boolean>
local function to_set(items)
    local set = {}
    if type(items) == "table" then
        for _, item in ipairs(items) do
            set[tostring(item):lower()] = true
        end
    end
    return set
end

--- Resolves the workspace root starting from `start_path` (or current buffer).
---@param start_path? string
---@return string
function M.find_root(start_path)
    local anchor = start_path
    if not anchor or anchor == "" then
        anchor = vim.api.nvim_buf_get_name(0)
    end
    if not anchor or anchor == "" then
        return norm_abs(vim.fn.getcwd())
    end

    local found = vim.fs.root(anchor, ROOT_MARKERS)
    if found and found ~= "" then
        return norm_abs(found)
    end
    return norm_abs(vim.fn.getcwd())
end

--- Lists workspace files via `git ls-files`, returning `nil` if unavailable.
---@param root string
---@param ext_set table<string, boolean>
---@param max_files integer
---@return string[]|nil
local function list_via_git(root, ext_set, max_files)
    if vim.fn.executable("git") ~= 1 then
        return nil
    end
    local res = vim.system(
        {
            "git",
            "-C",
            root,
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
        },
        { text = true }
    ):wait()
    if res.code ~= 0 or type(res.stdout) ~= "string" then
        return nil
    end

    local files = {}
    for line in res.stdout:gmatch("[^\r\n]+") do
        local rel = normalize_path(line)
        local ext = split_ext_stem(rel)
        if ext ~= "" and ext_set[ext] then
            local stat = uv.fs_stat(root .. "/" .. rel)
            if stat and stat.type == "file" then
                table.insert(files, rel)
                if #files >= max_files then
                    break
                end
            end
        end
    end
    table.sort(files)
    return files
end

--- Recursively walks `root` with `vim.uv.fs_scandir`, skipping `ignore_dirs`.
---@param root string
---@param ext_set table<string, boolean>
---@param ignore_set table<string, boolean>
---@param max_files integer
---@return string[]
local function list_via_walk(root, ext_set, ignore_set, max_files)
    local files = {}

    local function walk(rel_dir)
        if #files >= max_files then
            return
        end
        local abs_dir = rel_dir == "" and root or (root .. "/" .. rel_dir)
        local handle = uv.fs_scandir(abs_dir)
        if not handle then
            return
        end

        local dirs = {}
        while true do
            local name, kind = uv.fs_scandir_next(handle)
            if not name then
                break
            end
            if not kind then
                local st = uv.fs_stat(abs_dir .. "/" .. name)
                kind = st and st.type or nil
            end
            if kind == "directory" then
                if not ignore_set[name:lower()] then
                    table.insert(dirs, name)
                end
            elseif kind == "file" then
                local rel = rel_dir == "" and name or (rel_dir .. "/" .. name)
                local ext = split_ext_stem(rel)
                if ext ~= "" and ext_set[ext] then
                    table.insert(files, rel)
                    if #files >= max_files then
                        return
                    end
                end
            end
        end

        table.sort(dirs)
        for _, dir in ipairs(dirs) do
            if #files >= max_files then
                return
            end
            local child = rel_dir == "" and dir or (rel_dir .. "/" .. dir)
            walk(child)
        end
    end

    walk("")
    table.sort(files)
    return files
end

--- Lists filtered relative file paths under `root`.
---@param root string
---@param proj_cfg GraphProjectConfig
---@return string[]
function M.list_files(root, proj_cfg)
    local ext_set = to_set(proj_cfg.extensions)
    local ignore_set = to_set(proj_cfg.ignore_dirs)
    local max_files = proj_cfg.max_files or 1000

    if proj_cfg.use_git ~= false then
        local git_files = list_via_git(root, ext_set, max_files)
        if git_files ~= nil then
            return git_files
        end
    end
    return list_via_walk(root, ext_set, ignore_set, max_files)
end

--- Parses `go.mod` module path when present in `root`.
---@param root string
---@return string|nil
local function read_go_module(root)
    local text = read_head(root .. "/go.mod", 4096)
    if text == "" then
        return nil
    end
    return text:match("^%s*module%s+([^%s]+)")
        or text:match("\n%s*module%s+([^%s]+)")
end

--- Builds fast lookup indices over scanned `files`.
---@param root string
---@param files string[]
---@return table
local function build_index(root, files)
    local by_path = {}
    local by_stem = {}
    local by_dir = {}
    local rust_crates = {}

    for _, rel in ipairs(files) do
        by_path[rel] = true

        local _, stem = split_ext_stem(rel)
        local key = stem:lower()
        by_stem[key] = by_stem[key] or {}
        table.insert(by_stem[key], rel)

        local dir = dirname(rel)
        by_dir[dir] = by_dir[dir] or {}
        table.insert(by_dir[dir], rel)

        -- Match `<crate>/src/lib.rs` (or `main.rs`) for workspace Rust crates.
        local crate_name, entry = rel:match("([^/]+)/src/(lib%.rs)$")
        if not crate_name then
            crate_name, entry = rel:match("([^/]+)/src/(main%.rs)$")
        end
        if crate_name and entry then
            local ident = crate_name:gsub("%-", "_")
            if entry == "lib.rs" or not rust_crates[ident] then
                rust_crates[ident] = rel
            end
        end
    end

    return {
        by_path = by_path,
        by_stem = by_stem,
        by_dir = by_dir,
        rust_crates = rust_crates,
        go_module = read_go_module(root),
    }
end

--- Returns the first path from `candidates` present in `index.by_path`.
---@param index table
---@param candidates string[]
---@return string|nil
local function first_existing(index, candidates)
    for _, cand in ipairs(candidates) do
        if index.by_path[cand] then
            return cand
        end
    end
    return nil
end

--- Extracts Rust module, `crate::`, `super::`, and workspace crate links.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function rust_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    local _, stem = split_ext_stem(rel)
    local is_root = stem == "mod" or stem == "lib" or stem == "main"

    for name in text:gmatch("mod%s+([%w_]+)") do
        local cands = {
            join_rel(dir, name .. ".rs"),
            join_rel(dir, name .. "/mod.rs"),
        }
        if not is_root then
            table.insert(cands, join_rel(dir, stem .. "/" .. name .. ".rs"))
        end
        local hit = first_existing(index, cands)
        if hit then
            table.insert(links, hit)
        end
    end

    local src_dir = rel:match("^(.*src)/")
    if src_dir then
        for name in text:gmatch("crate::([%w_]+)") do
            local hit = first_existing(index, {
                join_rel(src_dir, name .. ".rs"),
                join_rel(src_dir, name .. "/mod.rs"),
            })
            if hit then
                table.insert(links, hit)
            end
        end
    end

    for name in text:gmatch("super::([%w_]+)") do
        local parent = is_root and dirname(dir) or dir
        local hit = first_existing(index, {
            join_rel(parent, name .. ".rs"),
            join_rel(parent, name .. "/mod.rs"),
        })
        if hit then
            table.insert(links, hit)
        end
    end

    for crate_ident, target in pairs(index.rust_crates) do
        if
            text:find(crate_ident .. "::", 1, true)
            or text:find("use " .. crate_ident, 1, true)
        then
            table.insert(links, target)
        end
    end

    return links
end

--- Extracts Lua `require(...)` module references.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function lua_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    local specs = {}

    for mod_name in text:gmatch("require%s*%(?%s*[\"']([^\"']+)[\"']%s*%)?") do
        table.insert(specs, mod_name)
    end

    for _, spec in ipairs(specs) do
        local mod_path = spec:gsub("%.", "/")
        local cands = {
            normalize_path("lua/" .. mod_path .. ".lua"),
            normalize_path("lua/" .. mod_path .. "/init.lua"),
            normalize_path(mod_path .. ".lua"),
            normalize_path(mod_path .. "/init.lua"),
            join_rel(dir, mod_path .. ".lua"),
            join_rel(dir, mod_path .. "/init.lua"),
        }
        local hit = first_existing(index, cands)
        if hit then
            table.insert(links, hit)
        end
    end

    return links
end

--- Extracts relative JS/TS `import` / `from` / `require` module links.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function script_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    local specs = {}

    local patterns = {
        "from%s+[\"']([^\"']+)[\"']",
        "import%s+[\"']([^\"']+)[\"']",
        "import%s*%(%s*[\"']([^\"']+)[\"']%s*%)",
        "require%s*%(%s*[\"']([^\"']+)[\"']%s*%)",
    }
    for _, pat in ipairs(patterns) do
        for spec in text:gmatch(pat) do
            if spec:sub(1, 1) == "." then
                table.insert(specs, spec)
            end
        end
    end

    for _, spec in ipairs(specs) do
        local base = join_rel(dir, spec)
        local cands = { base }
        for _, ext in ipairs(SCRIPT_EXTS) do
            table.insert(cands, base .. "." .. ext)
            table.insert(cands, base .. "/index." .. ext)
        end
        local hit = first_existing(index, cands)
        if hit then
            table.insert(links, hit)
        end
    end

    return links
end

--- Extracts Python `from` / `import` links (relative and root-relative).
---@param rel string
---@param text string
---@param index table
---@return string[]
local function python_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)

    for line in text:gmatch("[^\r\n]+") do
        local trimmed = line:match("^%s*(.-)%s*$")
        local mod_spec = trimmed:match("^from%s+([%w_%.]+)%s+import")
            or trimmed:match("^import%s+([%w_%.]+)")
        if mod_spec then
            local dots, rest = mod_spec:match("^(%.*)(.*)$")
            local mod_path = rest:gsub("%.", "/")
            local base_dir = dir
            if #dots > 1 then
                for _ = 2, #dots do
                    base_dir = dirname(base_dir)
                end
            elseif #dots == 0 then
                base_dir = ""
            end

            local cands = {}
            if mod_path ~= "" then
                table.insert(cands, join_rel(base_dir, mod_path .. ".py"))
                table.insert(
                    cands,
                    join_rel(base_dir, mod_path .. "/__init__.py")
                )
                if #dots == 0 and dir ~= "" then
                    table.insert(cands, join_rel(dir, mod_path .. ".py"))
                    table.insert(
                        cands,
                        join_rel(dir, mod_path .. "/__init__.py")
                    )
                end
            elseif #dots > 0 then
                table.insert(cands, join_rel(base_dir, "__init__.py"))
            end

            local hit = first_existing(index, cands)
            if hit then
                table.insert(links, hit)
            end
        end
    end

    return links
end

--- Extracts quoted `#include "..."` links for C and C++ files.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function c_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    for header in text:gmatch("#include%s+\"([^\"]+)\"") do
        local cand = join_rel(dir, header)
        if index.by_path[cand] then
            table.insert(links, cand)
        end
    end
    return links
end

--- Extracts Markdown `[[wikilinks]]` and `[label](path)` links.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function markdown_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)

    for inner in text:gmatch("%[%[([^%]]+)%]%]") do
        local target = inner:match("^([^|#]+)") or ""
        local stem = vim.trim(target):lower():gsub("%.md$", "")
        local matches = index.by_stem[stem]
        if matches and matches[1] then
            table.insert(links, matches[1])
        end
    end

    for target in text:gmatch("%]%(([^%)]+)%)") do
        local clean = vim.trim((target:match("^([^#]+)") or ""))
        if clean ~= "" and not clean:find("://", 1, true) then
            local cand = join_rel(dir, clean)
            local hit = first_existing(index, { cand, cand .. ".md" })
            if hit then
                table.insert(links, hit)
            end
        end
    end

    return links
end

--- Extracts local Go package imports matching `go.mod`'s module prefix.
---@param text string
---@param index table
---@return string[]
local function go_links(text, index)
    local links = {}
    local mod = index.go_module
    if not mod or mod == "" then
        return links
    end
    local prefix = mod .. "/"
    for pkg in text:gmatch("\"([^\"]+)\"") do
        if pkg:sub(1, #prefix) == prefix then
            local sub = normalize_path(pkg:sub(#prefix + 1))
            local dir_files = index.by_dir[sub]
            if dir_files then
                for _, cand in ipairs(dir_files) do
                    if split_ext_stem(cand) == "go" then
                        table.insert(links, cand)
                    end
                end
            end
        end
    end
    return links
end

--- Extracts outgoing relative-path links for `rel` based on its extension.
---@param rel string
---@param ext string
---@param text string
---@param index table
---@return string[]
local function extract_links(rel, ext, text, index)
    if ext == "rs" then
        return rust_links(rel, text, index)
    elseif ext == "lua" then
        return lua_links(rel, text, index)
    elseif
        ext == "js"
        or ext == "jsx"
        or ext == "ts"
        or ext == "tsx"
        or ext == "mjs"
        or ext == "cjs"
    then
        return script_links(rel, text, index)
    elseif ext == "py" then
        return python_links(rel, text, index)
    elseif
        ext == "c"
        or ext == "h"
        or ext == "cpp"
        or ext == "hpp"
        or ext == "cc"
    then
        return c_links(rel, text, index)
    elseif ext == "md" then
        return markdown_links(rel, text, index)
    elseif ext == "go" then
        return go_links(text, index)
    end
    return {}
end

--- Converts an absolute path inside `root` into a normalized relative path.
---@param root string
---@param abs_path string|nil
---@return string|nil
function M.to_relative(root, abs_path)
    if type(abs_path) ~= "string" or abs_path == "" then
        return nil
    end
    local clean_root = norm_abs(root)
    local clean_path = norm_abs(abs_path)
    local prefix = clean_root == "/" and "/" or (clean_root .. "/")
    if clean_path:sub(1, #prefix) == prefix then
        return normalize_path(clean_path:sub(#prefix + 1))
    end
    return nil
end

--- Builds search tags from directory segments and file extension.
---@param rel string
---@param ext string
---@return string[]
local function build_tags(rel, ext)
    local tags = {}
    local seen = {}
    local dir = dirname(rel)
    if dir ~= "" then
        for seg in dir:gmatch("[^/]+") do
            if not seen[seg] then
                seen[seg] = true
                table.insert(tags, seg)
            end
        end
    end
    if ext ~= "" and not seen[ext] then
        table.insert(tags, ext)
    end
    return tags
end

local DOC_EXTS = {
    md = true,
    markdown = true,
    mdx = true,
    rst = true,
    txt = true,
    adoc = true,
}

local CONFIG_EXTS = {
    json = true,
    toml = true,
    yaml = true,
    yml = true,
    ini = true,
    conf = true,
    lock = true,
}

local CONFIG_NAMES = {
    Makefile = true,
    makefile = true,
    Dockerfile = true,
    Justfile = true,
    justfile = true,
}

--- Classifies a project file into `"test"`, `"doc"`, `"config"`, or `"source"`.
---@param rel string
---@param ext string
---@return string
local function classify_kind(rel, ext)
    local base = basename(rel)
    if
        rel:match("^tests?/")
        or rel:match("/tests?/")
        or base:match("_test%.")
        or base:match("%.test%.")
        or base:match("_spec%.")
        or base:match("%.spec%.")
    then
        return "test"
    end
    if DOC_EXTS[ext] or rel:match("^docs?/") then
        return "doc"
    end
    if
        CONFIG_EXTS[ext]
        or CONFIG_NAMES[base]
        or base:sub(1, 1) == "."
    then
        return "config"
    end
    return "source"
end

--- Exposes runtime-toggleable provider options shown in the engine drawer.
---@param cfg GraphConfig|nil
---@return table[]
function M.get_options(cfg)
    local proj = (cfg and cfg.project) or {}
    local use_git = true
    if proj.use_git ~= nil then
        use_git = proj.use_git == true
    end
    return {
        {
            key = "use_git",
            label = "Use git ls-files",
            type = "bool",
            value = use_git,
        },
    }
end

--- Scans the project at `ctx.root` and returns a `GraphInput` table.
---@param ctx table
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local cfg = ctx.config or require("graph.config").get()
    local proj_cfg = cfg.project or {}
    local root = norm_abs(ctx.root or M.find_root(ctx.active_path))
    local files = type(ctx.files) == "table"
        and ctx.files
        or M.list_files(root, proj_cfg)
    local file_cache = type(ctx.file_cache) == "table"
        and ctx.file_cache
        or nil
    local index = build_index(root, files)
    -- Kept for `find_references`, so edge clicks resolve without rescanning.
    M._last = { root = root, index = index }
    local max_read = proj_cfg.max_read_bytes or 65536

    local active_rel = M.to_relative(root, ctx.active_path)
    if active_rel and not index.by_path[active_rel] then
        active_rel = nil
    end

    local nodes = {}
    local edge_seen = {}
    local edges = {}

    for _, rel in ipairs(files) do
        local ext = split_ext_stem(rel)
        local abs_path = root .. "/" .. rel
        table.insert(nodes, {
            id = rel,
            label = basename(rel),
            subtitle = rel,
            group = ext ~= "" and ext or nil,
            kind = classify_kind(rel, ext),
            active = (rel == active_rel),
            tags = build_tags(rel, ext),
            metadata = { path = abs_path },
        })

        local text = file_cache and file_cache[abs_path] or nil
        if text == nil then
            text = read_head(abs_path, max_read)
        end
        for _, target in ipairs(extract_links(rel, ext, text, index)) do
            if target ~= rel and index.by_path[target] then
                local key = rel .. "\0" .. target
                if not edge_seen[key] then
                    edge_seen[key] = true
                    table.insert(edges, {
                        source = rel,
                        target = target,
                        kind = "import",
                        directed = true,
                    })
                end
            end
        end
    end

    table.sort(edges, function(x, y)
        if x.source == y.source then
            return x.target < y.target
        end
        return x.source < y.source
    end)

    return {
        nodes = nodes,
        edges = edges,
        initial_focus = active_rel,
    }
end

--- Finds the lines in `ctx.source` whose imports resolve to `ctx.target`
--- (per-line link extraction), falling back to lines naming the target's
--- file stem (e.g. multi-line imports) unless checking in reverse.
---@param ctx GraphRefContext
---@return GraphRef[]
function M.find_references(ctx)
    local refs_mod = require("graph.refs")
    local root = ctx.root and norm_abs(ctx.root)
    if not root then
        return {}
    end
    if not (M._last and M._last.root == root) then
        local proj_cfg = (ctx.config and ctx.config.project) or {}
        M._last = {
            root = root,
            index = build_index(root, M.list_files(root, proj_cfg)),
        }
    end
    local index = M._last.index
    local src, dst = ctx.source, ctx.target
    if not index.by_path[src] then
        return {}
    end
    local path = ctx.source_meta.path or (root .. "/" .. src)
    local ext = split_ext_stem(src)
    local _, stem = split_ext_stem(dst)
    local lines = ctx.read_lines(path)

    local refs = {}
    for lnum, line in ipairs(lines) do
        for _, target in ipairs(extract_links(src, ext, line, index)) do
            if target == dst then
                table.insert(refs, refs_mod.make_ref(path, lnum, line, stem))
                break
            end
        end
    end
    if #refs == 0 and not ctx.reverse then
        local pat = "%f[%w_]" .. vim.pesc(stem) .. "%f[^%w_]"
        for lnum, line in ipairs(lines) do
            if line:find(pat) then
                table.insert(refs, refs_mod.make_ref(path, lnum, line, stem))
            end
        end
    end
    return refs
end

return M

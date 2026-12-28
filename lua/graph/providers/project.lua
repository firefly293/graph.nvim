--- Built-in code project graph provider.
---
--- Discovers workspace files (via `git ls-files` with a pure `vim.uv`
--- fallback) and extracts inter-file dependency links across Rust, Lua,
--- JavaScript/TypeScript, Python, C/C++, Markdown, and Go.

local git_mod = require("graph.git")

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
        git_mod.argv(root, {
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
        }),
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

--- Strips `//` and `/* */` comments and trailing commas from JSONC text.
---@param raw string
---@return string
local function strip_jsonc(raw)
    local out = {}
    local i = 1
    local n = #raw
    local in_str = false
    while i <= n do
        local c = raw:sub(i, i)
        if in_str then
            table.insert(out, c)
            if c == "\\" and i < n then
                i = i + 1
                table.insert(out, raw:sub(i, i))
            elseif c == "\"" then
                in_str = false
            end
            i = i + 1
        elseif c == "\"" then
            in_str = true
            table.insert(out, c)
            i = i + 1
        elseif c == "/" and raw:sub(i + 1, i + 1) == "/" then
            local nl = raw:find("\n", i + 2, true)
            i = nl or (n + 1)
        elseif c == "/" and raw:sub(i + 1, i + 1) == "*" then
            local close = raw:find("*/", i + 2, true)
            i = close and (close + 2) or (n + 1)
        else
            table.insert(out, c)
            i = i + 1
        end
    end
    local clean = table.concat(out)
    return (clean:gsub(",(%s*[}%]])", "%1"))
end

--- Reads `compilerOptions.baseUrl` and `paths` from `tsconfig.json` or
--- `jsconfig.json` (following a single relative `extends` chain if present).
---@param root string
---@return { base_url: string|nil, paths: table[] }|nil
local function read_ts_config(root)
    local function decode_file(abs)
        local raw = read_head(abs, 65536)
        if raw == "" then
            return nil
        end
        local ok, data = pcall(vim.json.decode, strip_jsonc(raw))
        return (ok and type(data) == "table") and data or nil
    end

    local cfg = decode_file(root .. "/tsconfig.json")
        or decode_file(root .. "/jsconfig.json")
    if not cfg then
        return nil
    end

    local opts = {}
    if type(cfg.extends) == "string" and cfg.extends:sub(1, 1) == "." then
        local ext_path = root .. "/" .. normalize_path(cfg.extends)
        if not ext_path:match("%.json$") then
            ext_path = ext_path .. ".json"
        end
        local parent = decode_file(ext_path)
        if parent and type(parent.compilerOptions) == "table" then
            opts = vim.deepcopy(parent.compilerOptions)
        end
    end
    if type(cfg.compilerOptions) == "table" then
        opts = vim.tbl_deep_extend("force", opts, cfg.compilerOptions)
    end

    local base_url = nil
    if type(opts.baseUrl) == "string" then
        base_url = normalize_path(opts.baseUrl)
    end

    local paths = {}
    if type(opts.paths) == "table" then
        for pat, targets in pairs(opts.paths) do
            if type(pat) == "string" and type(targets) == "table" then
                local star = pat:find("*", 1, true)
                local prefix = star and pat:sub(1, star - 1) or pat
                local suffix = star and pat:sub(star + 1) or ""
                table.insert(paths, {
                    pattern = pat,
                    wildcard = star ~= nil,
                    prefix = prefix,
                    suffix = suffix,
                    targets = targets,
                })
            end
        end
        -- Longer prefixes win first (e.g. `@/ui/*` before `@/*`).
        table.sort(paths, function(a, b)
            if #a.prefix ~= #b.prefix then
                return #a.prefix > #b.prefix
            end
            return a.pattern < b.pattern
        end)
    end

    if base_url == nil and #paths == 0 then
        return nil
    end
    return { base_url = base_url, paths = paths }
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
        ts_config = read_ts_config(root),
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

--- Recursively expands a Rust `use` brace body into slash-joined module paths.
---@param body string
---@param prefix string
---@param out string[]
local function expand_rust_braces(body, prefix, out)
    local i = 1
    local n = #body
    local depth = 0
    local start = 1

    local function flush(seg)
        local clean = seg:gsub("//[^\r\n]*", "")
            :match("^%s*(.-)%s*$")
        if clean == "" or clean == "self" or clean == "*" then
            return
        end
        local brace = clean:find("{", 1, true)
        if brace then
            local head = clean:sub(1, brace - 1)
                :gsub("::%s*$", "")
                :match("^%s*(.-)%s*$")
            local inner = clean:sub(brace + 1):match("^(.*)}%s*$") or ""
            local sub = head ~= "" and head:gsub("::", "/") or ""
            local next_prefix = prefix ~= ""
                and (sub ~= "" and (prefix .. "/" .. sub) or prefix)
                or sub
            if next_prefix ~= "" then
                table.insert(out, next_prefix)
            end
            expand_rust_braces(inner, next_prefix, out)
            return
        end
        -- Strip ` as Alias` and resolve segment prefixes (`a`, `a/b`).
        clean = clean:gsub("%s+as%s+[%w_]+$", "")
        local parts = {}
        for part in clean:gmatch("([%w_]+)") do
            if part ~= "self" then
                table.insert(parts, part)
            end
        end
        local cur = prefix
        for _, part in ipairs(parts) do
            cur = cur ~= "" and (cur .. "/" .. part) or part
            table.insert(out, cur)
        end
    end

    while i <= n do
        local c = body:sub(i, i)
        if c == "{" then
            depth = depth + 1
        elseif c == "}" then
            depth = math.max(0, depth - 1)
        elseif c == "," and depth == 0 then
            flush(body:sub(start, i - 1))
            start = i + 1
        end
        i = i + 1
    end
    flush(body:sub(start, n))
end

--- Finds all balanced `<root_kw>::...{ ... }` brace import groups in `text`.
---@param text string
---@param root_kw string `"crate"` or `"super"`.
---@return string[]
local function rust_brace_paths(text, root_kw)
    local paths = {}
    local pat = root_kw .. "::([%w_:]*)%s*{"
    local pos = 1
    while pos <= #text do
        local s, e, mid = text:find(pat, pos)
        if not s then
            break
        end
        local depth = 1
        local i = e + 1
        while i <= #text and depth > 0 do
            local c = text:sub(i, i)
            if c == "{" then
                depth = depth + 1
            elseif c == "}" then
                depth = depth - 1
            end
            i = i + 1
        end
        if depth == 0 then
            local inner = text:sub(e + 1, i - 2)
            local prefix = mid:gsub("::$", ""):gsub("::", "/")
            if prefix ~= "" then
                table.insert(paths, prefix)
            end
            expand_rust_braces(inner, prefix, paths)
            pos = i
        else
            pos = e + 1
        end
    end
    return paths
end

--- Resolves a slash-joined Rust module path under `base_dir`.
---@param base_dir string
---@param mod_rel string
---@param index table
---@return string|nil
local function resolve_rust_mod(base_dir, mod_rel, index)
    return first_existing(index, {
        join_rel(base_dir, mod_rel .. ".rs"),
        join_rel(base_dir, mod_rel .. "/mod.rs"),
    })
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
        for path in text:gmatch("crate::([%w_]+::[%w_]+)") do
            local hit = resolve_rust_mod(src_dir, path:gsub("::", "/"), index)
            if hit then
                table.insert(links, hit)
            end
        end
        for name in text:gmatch("crate::([%w_]+)") do
            local hit = resolve_rust_mod(src_dir, name, index)
            if hit then
                table.insert(links, hit)
            end
        end
        for _, mpath in ipairs(rust_brace_paths(text, "crate")) do
            local hit = resolve_rust_mod(src_dir, mpath, index)
            if hit then
                table.insert(links, hit)
            end
        end
    end

    local parent = is_root and dirname(dir) or dir
    for path in text:gmatch("super::([%w_]+::[%w_]+)") do
        local hit = resolve_rust_mod(parent, path:gsub("::", "/"), index)
        if hit then
            table.insert(links, hit)
        end
    end
    for name in text:gmatch("super::([%w_]+)") do
        local hit = resolve_rust_mod(parent, name, index)
        if hit then
            table.insert(links, hit)
        end
    end
    for _, mpath in ipairs(rust_brace_paths(text, "super")) do
        local hit = resolve_rust_mod(parent, mpath, index)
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

--- Resolves a JS/TS candidate base path across script extensions and indices.
---@param index table
---@param base string
---@return string|nil
local function resolve_script_base(index, base)
    local cands = { base }
    for _, ext in ipairs(SCRIPT_EXTS) do
        table.insert(cands, base .. "." .. ext)
        table.insert(cands, base .. "/index." .. ext)
    end
    return first_existing(index, cands)
end

--- Resolves a non-relative JS/TS specifier via `tsconfig.json` `paths` and
--- `baseUrl`.
---@param spec string
---@param index table
---@return string|nil
local function resolve_ts_alias(spec, index)
    local ts = index.ts_config
    if not ts then
        return nil
    end
    local base_dir = ts.base_url or ""
    for _, rule in ipairs(ts.paths) do
        local matched = nil
        if rule.wildcard then
            local p = rule.prefix
            local s = rule.suffix
            if
                #spec >= #p + #s
                and spec:sub(1, #p) == p
                and (s == "" or spec:sub(-#s) == s)
            then
                local end_idx = s == "" and #spec or (#spec - #s)
                matched = spec:sub(#p + 1, end_idx)
            end
        elseif spec == rule.pattern then
            matched = ""
        end
        if matched ~= nil then
            for _, target in ipairs(rule.targets) do
                if type(target) == "string" then
                    local rep = target
                    if rule.wildcard then
                        local safe = matched:gsub("%%", "%%%%")
                        rep = target:gsub("%*", safe, 1)
                    end
                    local hit = resolve_script_base(
                        index,
                        join_rel(base_dir, rep)
                    )
                    if hit then
                        return hit
                    end
                end
            end
        end
    end
    if ts.base_url ~= nil then
        return resolve_script_base(index, join_rel(ts.base_url, spec))
    end
    return nil
end

--- Extracts relative and `tsconfig.json`-aliased JS/TS module links.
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
            table.insert(specs, spec)
        end
    end

    for _, spec in ipairs(specs) do
        local hit
        if spec:sub(1, 1) == "." then
            hit = resolve_script_base(index, join_rel(dir, spec))
        else
            hit = resolve_ts_alias(spec, index)
        end
        if hit then
            table.insert(links, hit)
        end
    end

    return links
end

--- Resolves a Python module path under `base_dir` (and `dir` when unanchored).
---@param base_dir string
---@param dir string
---@param dots string
---@param mod_path string
---@param index table
---@return string|nil
local function resolve_py_mod(base_dir, dir, dots, mod_path, index)
    local cands = {}
    if mod_path ~= "" then
        table.insert(cands, join_rel(base_dir, mod_path .. ".py"))
        table.insert(cands, join_rel(base_dir, mod_path .. "/__init__.py"))
        if #dots == 0 and dir ~= "" then
            table.insert(cands, join_rel(dir, mod_path .. ".py"))
            table.insert(cands, join_rel(dir, mod_path .. "/__init__.py"))
        end
    elseif #dots > 0 then
        table.insert(cands, join_rel(base_dir, "__init__.py"))
    end
    return first_existing(index, cands)
end

--- Extracts Python `from` / `import` links, including multi-line `(...)`
--- blocks and imported submodule files.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function python_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    local lines = {}
    for line in text:gmatch("[^\r\n]+") do
        table.insert(lines, line)
    end

    local function resolve_from(mod_spec, items_text)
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
        local hit = resolve_py_mod(base_dir, dir, dots, mod_path, index)
        if hit then
            table.insert(links, hit)
        end
        if items_text and items_text ~= "" then
            for item in items_text:gmatch("[^,]+") do
                local name = item:match("^%s*([%w_]+)")
                if name then
                    local sub_path = mod_path ~= ""
                        and (mod_path .. "/" .. name)
                        or name
                    local sub_hit = resolve_py_mod(
                        base_dir,
                        dir,
                        dots,
                        sub_path,
                        index
                    )
                    if sub_hit then
                        table.insert(links, sub_hit)
                    end
                end
            end
        end
    end

    local i = 1
    while i <= #lines do
        local stripped = (lines[i]:gsub("#.*$", ""))
        local trimmed = stripped:match("^%s*(.-)%s*$")
        local mod_spec, after = trimmed:match(
            "^from%s+([%w_%.]+)%s+import%s+(.*)$"
        )
        if mod_spec then
            if after:sub(1, 1) == "(" then
                local parts = { after:sub(2) }
                local closed = after:find(")", 2, true) ~= nil
                while not closed and i < #lines do
                    i = i + 1
                    local next_s = (lines[i]:gsub("#.*$", ""))
                    local close_pos = next_s:find(")", 1, true)
                    if close_pos then
                        table.insert(parts, next_s:sub(1, close_pos - 1))
                        closed = true
                    else
                        table.insert(parts, next_s)
                    end
                end
                local joined = table.concat(parts, " "):gsub("%).*$", "")
                resolve_from(mod_spec, joined)
            else
                resolve_from(mod_spec, after)
            end
        else
            local imp_rest = trimmed:match("^import%s+(.+)$")
            if imp_rest then
                for item in imp_rest:gmatch("[^,]+") do
                    local spec = item:match("^%s*([%w_%.]+)")
                    if spec then
                        local hit = resolve_py_mod(
                            "",
                            dir,
                            "",
                            spec:gsub("%.", "/"),
                            index
                        )
                        if hit then
                            table.insert(links, hit)
                        end
                    end
                end
            end
        end
        i = i + 1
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

--- Checks whether `path` ends with `suffix` on a path-segment boundary.
---@param path string
---@param suffix string
---@return boolean
local function ends_with_path(path, suffix)
    if path == suffix then
        return true
    end
    local tail = "/" .. suffix
    return #path > #tail and path:sub(-#tail) == tail
end

--- Finds files in `index.by_stem` matching `stem` and a path suffix.
---@param index table
---@param stem string
---@param suffixes string[]
---@param exts table<string, boolean>
---@return string|nil
local function find_by_suffix(index, stem, suffixes, exts)
    local matches = index.by_stem[stem:lower()]
    if not matches then
        return nil
    end
    for _, suffix in ipairs(suffixes) do
        local low_suf = suffix:lower()
        for _, cand in ipairs(matches) do
            local ext = split_ext_stem(cand)
            if exts[ext] and ends_with_path(cand:lower(), low_suf) then
                return cand
            end
        end
    end
    return nil
end

--- Appends files of `exts` from any directory whose path ends with `dir_suf`.
---@param index table
---@param dir_suf string
---@param exts table<string, boolean>
---@param out string[]
local function add_dir_suffix_files(index, dir_suf, exts, out)
    local low_suf = dir_suf:lower()
    for dir, dir_files in pairs(index.by_dir) do
        if dir ~= "" and ends_with_path(dir:lower(), low_suf) then
            for _, cand in ipairs(dir_files) do
                if exts[split_ext_stem(cand)] then
                    table.insert(out, cand)
                end
            end
        end
    end
end

local JVM_EXTS = { java = true, kt = true, kts = true }

--- Extracts Java and Kotlin `import` links matching package paths.
---@param text string
---@param index table
---@return string[]
local function jvm_links(text, index)
    local links = {}
    for line in text:gmatch("[^\r\n]+") do
        local trimmed = line:match("^%s*(.-)%s*$")
        local spec = trimmed:match("^import%s+static%s+([%w_%.%*]+)")
            or trimmed:match("^import%s+([%w_%.%*]+)")
        if spec then
            local wildcard = spec:match("^(.+)%.%*$")
            if wildcard then
                add_dir_suffix_files(
                    index,
                    wildcard:gsub("%.", "/"),
                    JVM_EXTS,
                    links
                )
            else
                local slash = spec:gsub("%.", "/")
                local cls = spec:match("([^%.]+)$")
                local hit = find_by_suffix(index, cls, {
                    slash .. ".java",
                    slash .. ".kt",
                    slash .. ".kts",
                }, JVM_EXTS)
                if not hit then
                    -- Static member import (`pkg.ClassName.method`).
                    local parent = spec:match("^(.+)%.[^%.]+$")
                    if parent then
                        local p_cls = parent:match("([^%.]+)$")
                        local p_slash = parent:gsub("%.", "/")
                        hit = find_by_suffix(index, p_cls, {
                            p_slash .. ".java",
                            p_slash .. ".kt",
                            p_slash .. ".kts",
                        }, JVM_EXTS)
                    end
                end
                if hit then
                    table.insert(links, hit)
                end
            end
        end
    end
    return links
end

--- Extracts relative Zig `@import("...")` file links.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function zig_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    for target in text:gmatch("@import%s*%(%s*\"([^\"]+)\"%s*%)") do
        if target:match("%.zig$") then
            local cand = join_rel(dir, target)
            if index.by_path[cand] then
                table.insert(links, cand)
            end
        end
    end
    return links
end

--- Converts an Elixir CamelCase segment to snake_case.
---@param seg string
---@return string
local function to_snake(seg)
    local s = seg:gsub("(%u+)(%u%l)", "%1_%2")
    s = s:gsub("(%l)(%u)", "%1_%2")
    return s:lower()
end

local ELIXIR_EXTS = { ex = true, exs = true }

--- Extracts Elixir `alias` / `import` / `use` / `require` module links.
---@param text string
---@param index table
---@return string[]
local function elixir_links(text, index)
    local links = {}
    local mods = {}

    local function push_mod(name)
        if name and name ~= "" then
            table.insert(mods, name)
        end
    end

    for line in text:gmatch("[^\r\n]+") do
        local stripped = (line:gsub("#.*$", ""))
        local kw, rest = stripped:match("^%s*(%a+)%s+(.+)$")
        if
            kw == "alias"
            or kw == "import"
            or kw == "use"
            or kw == "require"
        then
            local prefix, body = rest:match("^([%u][%w_%.]*)%.{(.-)}")
            if prefix and body then
                for item in body:gmatch("[^,]+") do
                    local sub = item:match("^%s*([%u][%w_%.]*)")
                    if sub then
                        push_mod(prefix .. "." .. sub)
                    end
                end
            else
                local mod = rest:match("^([%u][%w_%.]*)")
                push_mod(mod)
            end
        end
    end

    for _, mod in ipairs(mods) do
        local segs = {}
        for seg in mod:gmatch("[^%.]+") do
            table.insert(segs, to_snake(seg))
        end
        if #segs > 0 then
            local last = segs[#segs]
            local full = table.concat(segs, "/")
            local suffixes = { full .. ".ex", full .. ".exs" }
            if #segs > 1 then
                local without_app = table.concat(segs, "/", 2)
                table.insert(suffixes, without_app .. ".ex")
                table.insert(suffixes, without_app .. ".exs")
            end
            local hit = find_by_suffix(index, last, suffixes, ELIXIR_EXTS)
            if hit then
                table.insert(links, hit)
            end
        end
    end
    return links
end

local CSHARP_EXTS = { cs = true }

--- Extracts C# `using` namespace and static type links.
---@param text string
---@param index table
---@return string[]
local function csharp_links(text, index)
    local links = {}
    for line in text:gmatch("[^\r\n]+") do
        local trimmed = line:match("^%s*(.-)%s*$")
        local spec = trimmed:match("^global%s+using%s+static%s+([%w_%.]+)%s*;")
            or trimmed:match("^global%s+using%s+[%w_]+%s*=%s*([%w_%.]+)%s*;")
            or trimmed:match("^global%s+using%s+([%w_%.]+)%s*;")
            or trimmed:match("^using%s+static%s+([%w_%.]+)%s*;")
            or trimmed:match("^using%s+[%w_]+%s*=%s*([%w_%.]+)%s*;")
            or trimmed:match("^using%s+([%w_%.]+)%s*;")
        if spec then
            local slash = spec:gsub("%.", "/")
            local trimmed_ns = slash:match("^[^/]+/(.+)$")
            local last = spec:match("([^%.]+)$")
            local suffixes = { slash .. ".cs" }
            if trimmed_ns then
                table.insert(suffixes, trimmed_ns .. ".cs")
            end
            local hit = find_by_suffix(index, last, suffixes, CSHARP_EXTS)
            if hit then
                table.insert(links, hit)
            else
                local before = #links
                add_dir_suffix_files(index, slash, CSHARP_EXTS, links)
                if #links == before and trimmed_ns then
                    add_dir_suffix_files(index, trimmed_ns, CSHARP_EXTS, links)
                end
            end
        end
    end
    return links
end

--- Extracts Ruby `require_relative` and local `require` links.
---@param rel string
---@param text string
---@param index table
---@return string[]
local function ruby_links(rel, text, index)
    local links = {}
    local dir = dirname(rel)
    for spec in text:gmatch("require_relative%s*%(?%s*[\"']([^\"']+)[\"']") do
        local base = join_rel(dir, spec)
        local hit = first_existing(index, { base, base .. ".rb" })
        if hit then
            table.insert(links, hit)
        end
    end
    for spec in text:gmatch("%f[%w_]require%s*%(?%s*[\"']([^\"']+)[\"']") do
        local clean = normalize_path(spec)
        local hit = first_existing(index, {
            normalize_path("lib/" .. clean .. ".rb"),
            normalize_path("lib/" .. clean),
            clean .. ".rb",
            clean,
            join_rel(dir, clean .. ".rb"),
        })
        if hit then
            table.insert(links, hit)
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
    elseif ext == "java" or ext == "kt" or ext == "kts" then
        return jvm_links(text, index)
    elseif ext == "zig" then
        return zig_links(rel, text, index)
    elseif ext == "ex" or ext == "exs" then
        return elixir_links(text, index)
    elseif ext == "cs" then
        return csharp_links(text, index)
    elseif ext == "rb" then
        return ruby_links(rel, text, index)
    end
    return {}
end

--- Drops links remembered in `parsed` unless they were resolved against the
--- same file list, Go module, and tsconfig aliases.
---@param parsed table<any, table>
---@param files string[]
---@param index table
local function reset_stale_links(parsed, files, index)
    local prev = parsed[1]
    local same = prev
        and prev.go_module == index.go_module
        and #prev.files == #files
        and vim.deep_equal(prev.ts_config, index.ts_config)
    if same and prev.files ~= files then
        for i, rel in ipairs(files) do
            if prev.files[i] ~= rel then
                same = false
                break
            end
        end
    end
    if not same then
        for key in pairs(parsed) do
            parsed[key] = nil
        end
    end
    parsed[1] = {
        files = files,
        go_module = index.go_module,
        ts_config = index.ts_config,
    }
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
    local git_cfg = (cfg and cfg.git) or {}
    local use_git = true
    if proj.use_git ~= nil then
        use_git = proj.use_git == true
    end
    local size_by_churn = git_cfg.size_by_churn == true
    if proj.size_by_churn ~= nil then
        size_by_churn = proj.size_by_churn == true
    end
    return {
        {
            key = "use_git",
            label = "Use git ls-files",
            type = "bool",
            value = use_git,
        },
        {
            key = "size_by_churn",
            label = "Size by git churn",
            type = "bool",
            value = size_by_churn,
        },
    }
end

--- Scans the project at `ctx.root` and returns a `GraphInput` table.
---@param ctx table
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local scanner = require("graph.scanner")
    local yield = ctx.yield or function() end
    local cfg = ctx.config or require("graph.config").get()
    local proj_cfg = cfg.project or {}
    local git_cfg = cfg.git or {}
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
    if ctx.parsed then
        reset_stale_links(ctx.parsed, files, index)
    end
    local max_read = proj_cfg.max_read_bytes or 65536

    local size_by_churn = git_cfg.size_by_churn == true
    if proj_cfg.size_by_churn ~= nil then
        size_by_churn = proj_cfg.size_by_churn == true
    end
    local git_mod = nil
    local churn = nil
    local max_churn = 0
    if size_by_churn then
        git_mod = require("graph.git")
        churn = git_mod.churn(root, git_cfg.churn_commits)
        for _, rel in ipairs(files) do
            local c = churn[rel] or 0
            if c > max_churn then
                max_churn = c
            end
        end
    end

    local active_rel = M.to_relative(root, ctx.active_path)
    if active_rel and not index.by_path[active_rel] then
        active_rel = nil
    end

    local nodes = {}
    local edge_seen = {}
    local edges = {}

    for _, rel in ipairs(files) do
        yield()
        local ext = split_ext_stem(rel)
        local abs_path = root .. "/" .. rel
        local size = nil
        if churn and max_churn > 0 then
            size = git_mod.churn_size(churn[rel] or 0, max_churn)
        end
        table.insert(nodes, {
            id = rel,
            label = basename(rel),
            subtitle = rel,
            group = ext ~= "" and ext or nil,
            kind = classify_kind(rel, ext),
            size = size,
            active = (rel == active_rel),
            tags = build_tags(rel, ext),
            metadata = { path = abs_path },
        })

        local text = file_cache and file_cache[abs_path] or nil
        if text == nil then
            text = read_head(abs_path, max_read)
        end
        local links = scanner.memo(ctx, rel, text, function()
            return extract_links(rel, ext, text, index)
        end)
        for _, target in ipairs(links) do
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

--- Granular Treesitter/regex symbol graph provider (`file -> symbol`
--- containment and `caller -> callee` edges with line/col jump metadata).

local M = {
    name = "symbols",
}

local uv = vim.uv or vim.loop
local lsp = require("graph.lsp")

--- Total time a scan may spend on synchronous LSP `documentSymbol` calls.
local LSP_SYMBOL_BUDGET_MS = 1500

--- Per-file cap on a `documentSymbol` request.
local LSP_SYMBOL_TIMEOUT_MS = 800

--- Timeout for LSP `references` lookups when clicking a call edge.
local LSP_REFS_TIMEOUT_MS = 1500

local CODE_EXTS = {
    rs = "rust",
    lua = "lua",
    py = "python",
    js = "javascript",
    jsx = "javascript",
    ts = "typescript",
    tsx = "tsx",
    mjs = "javascript",
    cjs = "javascript",
    go = "go",
    c = "c",
    h = "c",
    cpp = "cpp",
    hpp = "cpp",
    cc = "cpp",
}

local IGNORE_CALLS = {
    ["if"] = true,
    ["for"] = true,
    ["while"] = true,
    ["switch"] = true,
    ["catch"] = true,
    ["return"] = true,
    ["sizeof"] = true,
    ["typeof"] = true,
    ["match"] = true,
    ["elseif"] = true,
    ["until"] = true,
}

--- Normalizes an absolute path without trailing slashes.
---@param path string
---@return string
local function norm_abs(path)
    local clean = path:gsub("\\", "/")
    if #clean > 1 then
        clean = clean:gsub("/+$", "")
    end
    return clean
end

--- Returns filename component of `rel_path`.
---@param rel_path string
---@return string
local function basename(rel_path)
    return rel_path:match("([^/]+)$") or rel_path
end

--- Returns lowercase file extension (without dot) for `rel_path`.
---@param rel_path string
---@return string
local function ext_of(rel_path)
    local name = basename(rel_path)
    local _, ext = name:match("^(.+)%.([^%.]+)$")
    return ext and ext:lower() or ""
end

--- Reads up to `limit` bytes from `abs_path`.
---@param abs_path string
---@param limit integer
---@return string|nil
local function read_file(abs_path, limit)
    local fd = uv.fs_open(abs_path, "r", 438)
    if not fd then
        return nil
    end
    local stat = uv.fs_fstat(fd)
    local size = stat and stat.size or 0
    if size > limit then
        size = limit
    end
    local data = size > 0 and uv.fs_read(fd, size, 0) or ""
    uv.fs_close(fd)
    return data
end

--- Resolves workspace root by delegating to `project.find_root`.
---@param start_path string|nil
---@return string
function M.find_root(start_path)
    return require("graph.providers.project").find_root(start_path)
end

--- Exposes runtime symbol scope toggle in the in-TUI drawer.
---@param cfg GraphConfig|nil
---@return table[]
function M.get_options(cfg)
    local sym_cfg = (cfg and cfg.symbols) or {}
    local scope = sym_cfg.scope == "current_file"
        and "current_file"
        or "workspace"
    return {
        {
            key = "scope",
            label = "Symbol scope",
            type = "choice",
            value = scope,
            choices = { "workspace", "current_file" },
        },
        {
            key = "lsp_symbols",
            label = "LSP symbols",
            type = "bool",
            value = sym_cfg.lsp_symbols ~= false,
        },
        {
            key = "lsp_refs",
            label = "LSP call refs",
            type = "bool",
            value = sym_cfg.lsp_refs ~= false,
        },
    }
end

--- Maps Treesitter node type to a graph symbol kind, or nil to skip.
---@param ts_type string
---@return string|nil
local function map_ts_kind(ts_type)
    if ts_type == "function_declaration" or ts_type == "function_definition"
        or ts_type == "function_item"
    then
        return "function"
    elseif ts_type == "method_declaration" or ts_type == "method_definition"
    then
        return "method"
    elseif ts_type == "struct_item" or ts_type == "struct_specifier"
        or ts_type == "interface_declaration" or ts_type == "enum_item"
    then
        return "struct"
    elseif ts_type == "class_declaration" or ts_type == "class_definition"
        or ts_type == "class_specifier" or ts_type == "trait_item"
    then
        return "class"
    end
    return nil
end

--- Finds the identifier node inside a Treesitter definition node.
---@param node userdata
---@return userdata|nil
local function find_ts_name_node(node)
    local by_field = node:field("name")
    if type(by_field) == "table" and by_field[1] then
        return by_field[1]
    end
    for child in node:iter_children() do
        local ct = child:type()
        if
            ct == "identifier"
            or ct == "type_identifier"
            or ct == "property_identifier"
            or ct == "method_index_expression"
            or ct == "dot_index_expression"
        then
            return child
        end
    end
    return nil
end

--- Extracts symbols with `vim.treesitter` when a parser is installed.
---@param text string
---@param ts_lang string
---@return table[]|nil
local function extract_treesitter(text, ts_lang)
    if not vim.treesitter or not vim.treesitter.get_string_parser then
        return nil
    end
    local ok_p, parser = pcall(vim.treesitter.get_string_parser, text, ts_lang)
    if not ok_p or not parser then
        return nil
    end
    local ok_t, trees = pcall(parser.parse, parser)
    if not ok_t or not trees or not trees[1] then
        return nil
    end

    local root = trees[1]:root()
    local syms = {}

    local function walk(node, in_container)
        local kind = map_ts_kind(node:type())
        local next_container = in_container
        if kind then
            local name_node = find_ts_name_node(node)
            if name_node then
                local raw_name = vim.treesitter.get_node_text(name_node, text)
                raw_name = vim.trim((raw_name or ""):gsub("%s+", " "))
                if raw_name ~= "" then
                    local sym_kind = kind
                    if kind == "function" and (
                        in_container or raw_name:find(":", 1, true)
                    ) then
                        sym_kind = "method"
                    end
                    local sr, sc = name_node:start()
                    local _, _, er, _ = node:range()
                    table.insert(syms, {
                        name = raw_name,
                        kind = sym_kind,
                        line = sr + 1,
                        col = sc + 1,
                        end_line = er + 1,
                    })
                end
            end
            if kind == "class" or kind == "struct" then
                next_container = true
            end
        elseif node:type() == "impl_item" then
            next_container = true
        end

        for child in node:iter_children() do
            if child:named() then
                walk(child, next_container)
            end
        end
    end

    walk(root, false)
    if #syms == 0 then
        return nil
    end
    return syms
end

--- Splits text into 1-based lines preserving line numbers.
---@param text string
---@return string[]
local function split_lines(text)
    local lines = {}
    local pos = 1
    while true do
        local nl = text:find("\n", pos, true)
        if not nl then
            table.insert(lines, (text:sub(pos):gsub("\r$", "")))
            break
        end
        table.insert(lines, (text:sub(pos, nl - 1):gsub("\r$", "")))
        pos = nl + 1
    end
    return lines
end

--- Computes 1-based column of `needle` within `line`.
---@param line string
---@param needle string
---@return integer
local function col_of(line, needle)
    local idx = line:find(needle, 1, true)
    return idx or 1
end

--- Regex symbol extractor used when Treesitter lacks a parser for `ext`.
---@param lines string[]
---@param ext string
---@return table[]
local function extract_regex(lines, ext)
    local syms = {}
    local py_class_indent = nil

    local function push(name, kind, line_idx, raw_line)
        table.insert(syms, {
            name = name,
            kind = kind,
            line = line_idx,
            col = col_of(raw_line, name),
            end_line = nil,
        })
    end

    for i, line in ipairs(lines) do
        if ext == "lua" then
            local name = line:match("^%s*local%s+function%s+([%w_%.]+)%s*%(")
                or line:match("^%s*function%s+([%w_%.:]+)%s*%(")
            if name then
                local kind = name:find(":", 1, true) and "method"
                    or "function"
                push(name, kind, i, line)
            end
        elseif ext == "rs" then
            local sname = line:match("^%s*p?u?b?%s*struct%s+([%w_]+)")
                or line:match("^%s*pub%([^)]+%)%s+struct%s+([%w_]+)")
                or line:match("^%s*pub%s+enum%s+([%w_]+)")
                or line:match("^%s*enum%s+([%w_]+)")
            local cname = line:match("^%s*pub%s+trait%s+([%w_]+)")
                or line:match("^%s*trait%s+([%w_]+)")
            local indent, fname = line:match(
                "^(%s*)p?u?b?%s*a?s?y?n?c?%s*fn%s+([%w_]+)"
            )
            if not fname then
                indent, fname = line:match(
                    "^(%s*)pub%([^)]+%)%s+a?s?y?n?c?%s*fn%s+([%w_]+)"
                )
            end
            if sname then
                push(sname, "struct", i, line)
            elseif cname then
                push(cname, "class", i, line)
            elseif fname then
                local kind = (#indent > 0) and "method" or "function"
                push(fname, kind, i, line)
            end
        elseif ext == "py" then
            local c_ind, cname = line:match("^(%s*)class%s+([%w_]+)")
            local f_ind, fname = line:match(
                "^(%s*)a?s?y?n?c?%s*def%s+([%w_]+)%s*%("
            )
            if cname then
                py_class_indent = #c_ind
                push(cname, "class", i, line)
            elseif fname then
                if py_class_indent and #f_ind <= py_class_indent then
                    py_class_indent = nil
                end
                local kind = (py_class_indent and #f_ind > py_class_indent)
                    and "method"
                    or "function"
                push(fname, kind, i, line)
            end
        elseif ext == "go" then
            local st = line:match("^type%s+([%w_]+)%s+struct")
            local iface = line:match("^type%s+([%w_]+)%s+interface")
            local meth = line:match("^func%s+%([^)]+%)%s+([%w_]+)%s*%(")
            local fn = line:match("^func%s+([%w_]+)%s*%(")
            if st then
                push(st, "struct", i, line)
            elseif iface then
                push(iface, "class", i, line)
            elseif meth then
                push(meth, "method", i, line)
            elseif fn then
                push(fn, "function", i, line)
            end
        elseif CODE_EXTS[ext] then
            local st = line:match("^%s*interface%s+([%w_]+)")
                or line:match("^%s*struct%s+([%w_]+)")
            local cls = line:match("^%s*e?x?p?o?r?t?%s*class%s+([%w_]+)")
            local fn = line:match(
                "^%s*e?x?p?o?r?t?%s*a?s?y?n?c?%s*function%s+([%w_]+)"
            )
                or line:match("^%s*[%w_%*:%s]+%s+([%w_]+)%s*%([^;]*%)%s*{%s*$")
            if st then
                push(st, "struct", i, line)
            elseif cls then
                push(cls, "class", i, line)
            elseif fn and not IGNORE_CALLS[fn] then
                push(fn, "function", i, line)
            end
        end
    end

    return syms
end

--- Assigns fallback `end_line` spans using sorted symbol positions.
---@param syms table[]
---@param total_lines integer
local function fill_end_lines(syms, total_lines)
    table.sort(syms, function(a, b)
        if a.line ~= b.line then
            return a.line < b.line
        end
        return a.col < b.col
    end)
    for i, sym in ipairs(syms) do
        if not sym.end_line or sym.end_line < sym.line then
            local nxt = syms[i + 1]
            sym.end_line = nxt and math.max(sym.line, nxt.line - 1)
                or total_lines
        end
    end
end

--- Returns short trailing identifier for qualified symbol names like `M.foo`.
---@param name string
---@return string
local function short_name(name)
    return name:match("[:%.]([%w_]+)$") or name
end

--- Strips declaration header before the parameter list on a definition line.
---@param line string
---@return string
local function strip_def_header(line)
    local open_paren = line:find("(", 1, true)
    if open_paren then
        return line:sub(open_paren + 1)
    end
    return line
end

--- Returns true when `line` is a line comment.
---@param line string
---@return boolean
local function is_comment_line(line)
    local t = line:match("^%s*(.*)$")
    return t:sub(1, 2) == "--" or t:sub(1, 2) == "//" or t:sub(1, 1) == "#"
end

---@class GraphFileSymbol
---@field name string Symbol name (possibly `Parent.child`).
---@field kind string `function`, `method`, `class`, or `struct`.
---@field line integer 1-based definition line.
---@field col integer 1-based column of the name.
---@field end_line integer 1-based last line of the body.

--- Extracts definitions from one file's `lines` (Treesitter, then regex
--- fallback) with `end_line` filled, for callers such as the LSP provider
--- that need enclosing-function lookups.
---@param path string File path (extension selects the parser).
---@param lines string[]
---@return GraphFileSymbol[]
function M.file_symbols(path, lines)
    local ext = ext_of(path)
    local ts_lang = CODE_EXTS[ext]
    if not ts_lang then
        return {}
    end
    local syms = extract_treesitter(table.concat(lines, "\n"), ts_lang)
    if not syms or #syms == 0 then
        syms = extract_regex(lines, ext)
    end
    fill_end_lines(syms, #lines)
    return syms
end

--- Returns a loaded buffer editing `abs_path`, if any.
---@param abs_path string
---@return integer|nil
local function loaded_buf(abs_path)
    local want = uv.fs_realpath(abs_path) or vim.fs.normalize(abs_path)
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].buftype == "" then
            local name = vim.api.nvim_buf_get_name(buf)
            if
                name ~= ""
                and (uv.fs_realpath(name) or vim.fs.normalize(name)) == want
            then
                return buf
            end
        end
    end
    return nil
end

--- Extracts symbols for `abs_path` from an attached language server's
--- `documentSymbol` (hierarchical or flat), qualifying nested names with
--- their class/struct/module (`Parent.child`). Only files open in a buffer
--- are asked, within `timeout_ms`.
---@param abs_path string
---@param timeout_ms integer
---@return table[]|nil syms, string[]|nil lines Buffer lines the ranges use.
local function extract_lsp(abs_path, timeout_ms)
    if timeout_ms <= 0 then
        return nil
    end
    local bufnr = loaded_buf(abs_path)
    if not bufnr then
        return nil
    end
    local method = "textDocument/documentSymbol"
    local client = lsp.clients(method, { bufnr = bufnr })[1]
    if not client then
        return nil
    end
    local result = lsp.request_sync(client, method, {
        textDocument = { uri = vim.uri_from_bufnr(bufnr) },
    }, bufnr, timeout_ms)
    if type(result) ~= "table" or #result == 0 then
        return nil
    end
    local enc = lsp.encoding(client)
    local lines = vim.api.nvim_buf_get_lines(bufnr, 0, -1, false)
    local syms = {}

    local function add(name, kind_num, start, finish, container)
        local kind = lsp.symbol_kind(kind_num)
        if not kind or kind == "module" then
            return
        end
        local lnum = start.line + 1
        table.insert(syms, {
            name = container and (container .. "." .. name) or name,
            kind = kind,
            line = lnum,
            col = lsp.byte_col(lines[lnum], start.character, enc),
            end_line = finish.line + 1,
        })
    end

    local function walk(list, container)
        for _, s in ipairs(list) do
            if s.location then
                local range = s.location.range
                local parent = s.containerName ~= "" and s.containerName or nil
                add(s.name, s.kind, range.start, range["end"], parent)
            else
                local start = (s.selectionRange or s.range).start
                add(s.name, s.kind, start, s.range["end"], container)
                if type(s.children) == "table" then
                    local kind = lsp.symbol_kind(s.kind)
                    local nested = container
                    if
                        kind == "class"
                        or kind == "struct"
                        or kind == "module"
                    then
                        nested = container and (container .. "." .. s.name)
                            or s.name
                    end
                    walk(s.children, nested)
                end
            end
        end
    end
    walk(result, nil)
    if #syms == 0 then
        return nil
    end
    return syms, lines
end

--- Call sites of the callee inside the caller's body, from the language
--- server's `references` (so name clashes and aliases are handled). Returns
--- `nil` when no server can answer, letting the caller fall back.
---@param ctx GraphRefContext
---@return GraphRef[]|nil
local function lsp_call_refs(ctx)
    local sm, tm = ctx.source_meta, ctx.target_meta
    if not (tm.path and tm.line and sm.path and sm.line) then
        return nil
    end
    local method = "textDocument/references"
    local client = lsp.clients(method, { path = tm.path })[1]
    if not client then
        return nil
    end
    local enc = lsp.encoding(client)
    local def_line = ctx.read_lines(tm.path)[tm.line] or ""
    local result = lsp.request_sync(client, method, {
        textDocument = { uri = lsp.path_to_uri(tm.path) },
        position = {
            line = tm.line - 1,
            character = lsp.lsp_character(def_line, (tm.col or 1) - 1, enc),
        },
        context = { includeDeclaration = false },
    }, lsp.attached_buf(client), LSP_REFS_TIMEOUT_MS)
    if type(result) ~= "table" then
        return nil
    end
    local refs_mod = require("graph.refs")
    local caller = uv.fs_realpath(sm.path) or vim.fs.normalize(sm.path)
    local last = sm.end_line or (sm.line + 200)
    local lines = ctx.read_lines(sm.path)
    local refs = {}
    for _, loc in ipairs(result) do
        local path = lsp.uri_to_path(loc.uri)
        local lnum = loc.range.start.line + 1
        if
            (uv.fs_realpath(path) or vim.fs.normalize(path)) == caller
            and lnum >= sm.line
            and lnum <= last
        then
            local line = lines[lnum] or ""
            local ref = refs_mod.make_ref(sm.path, lnum, line)
            ref.col = lsp.byte_col(line, loc.range.start.character, enc)
            table.insert(refs, ref)
        end
    end
    return refs
end

--- Scans files and constructs file/symbol containment and call graph data.
---@param ctx { root?: string, active_path?: string, config?: GraphConfig }
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local scanner = require("graph.scanner")
    local yield = ctx.yield or function() end
    local cfg = ctx.config or require("graph.config").get()
    local sym_cfg = cfg.symbols or {}
    local proj_cfg = cfg.project or {}
    local project = require("graph.providers.project")
    local root = norm_abs(ctx.root or M.find_root(ctx.active_path))
    local scope = sym_cfg.scope == "current_file"
        and "current_file"
        or "workspace"
    local max_files = sym_cfg.max_files or 120
    local max_read = proj_cfg.max_read_bytes or 65536
    local use_lsp = sym_cfg.lsp_symbols ~= false
    local lsp_spent_ms = 0

    local file_cache = type(ctx.file_cache) == "table"
        and ctx.file_cache
        or nil
    local active_rel = project.to_relative(root, ctx.active_path)
    local target_files = {}
    if scope == "current_file" and active_rel then
        local ext = ext_of(active_rel)
        if CODE_EXTS[ext] then
            target_files = { active_rel }
        end
    else
        local all_files = type(ctx.files) == "table"
            and ctx.files
            or project.list_files(root, proj_cfg)
        for _, rel in ipairs(all_files) do
            if CODE_EXTS[ext_of(rel)] then
                table.insert(target_files, rel)
                if #target_files >= max_files then
                    break
                end
            end
        end
    end

    local nodes = {}
    local edges = {}
    local by_exact = {}
    local by_short = {}
    local parsed_files = {}

    local function reg_lookup(tbl, key, item)
        if not tbl[key] then
            tbl[key] = {}
        end
        table.insert(tbl[key], item)
    end

    for _, rel in ipairs(target_files) do
        yield()
        local ext = ext_of(rel)
        local ts_lang = CODE_EXTS[ext]
        local abs_path = root .. "/" .. rel
        local text = file_cache and file_cache[abs_path] or nil
        if text == nil then
            text = read_file(abs_path, max_read)
        end
        if text and text ~= "" then
            local lines, syms
            if use_lsp then
                local started = uv.hrtime()
                local budget = LSP_SYMBOL_BUDGET_MS - lsp_spent_ms
                local lsp_syms, buf_lines = extract_lsp(
                    abs_path,
                    math.min(LSP_SYMBOL_TIMEOUT_MS, math.floor(budget))
                )
                lsp_spent_ms = lsp_spent_ms
                    + (uv.hrtime() - started) / 1e6
                if lsp_syms and #lsp_syms > 0 then
                    syms, lines = lsp_syms, buf_lines
                    fill_end_lines(syms, #lines)
                end
            end
            if not syms then
                local parsed = scanner.memo(ctx, rel, text, function()
                    local split = split_lines(text)
                    local found = extract_treesitter(text, ts_lang)
                    if not found or #found == 0 then
                        found = extract_regex(split, ext)
                    end
                    fill_end_lines(found, #split)
                    return { syms = found, lines = split }
                end)
                syms, lines = parsed.syms, parsed.lines
            end

            if #syms > 0 then
                local file_id = "file:" .. rel
                table.insert(nodes, {
                    id = file_id,
                    label = basename(rel),
                    subtitle = rel,
                    group = ext ~= "" and ext or "file",
                    kind = "file",
                    active = (rel == active_rel),
                    tags = { ext, "file" },
                    metadata = {
                        path = abs_path,
                        line = 1,
                        col = 1,
                    },
                })

                local used_ids = {}
                local sym_entries = {}
                for _, sym in ipairs(syms) do
                    local base_id = rel .. "::" .. sym.name
                    local sym_id = used_ids[base_id]
                        and (base_id .. ":" .. sym.line)
                        or base_id
                    used_ids[base_id] = true

                    table.insert(nodes, {
                        id = sym_id,
                        label = sym.name,
                        subtitle = string.format("%s:%d", rel, sym.line),
                        group = sym.kind,
                        kind = sym.kind,
                        parent = file_id,
                        active = false,
                        tags = { sym.kind, ext },
                        metadata = {
                            path = abs_path,
                            line = sym.line,
                            end_line = sym.end_line,
                            col = sym.col,
                            symbol = sym.name,
                        },
                    })

                    table.insert(edges, {
                        source = file_id,
                        target = sym_id,
                        kind = "contains",
                        directed = true,
                    })

                    local entry = {
                        id = sym_id,
                        rel = rel,
                        name = sym.name,
                        short = short_name(sym.name),
                        kind = sym.kind,
                        line = sym.line,
                        end_line = sym.end_line,
                    }
                    table.insert(sym_entries, entry)
                    reg_lookup(by_exact, sym.name, entry)
                    reg_lookup(by_short, entry.short, entry)
                end

                table.insert(parsed_files, {
                    rel = rel,
                    lines = lines,
                    syms = sym_entries,
                })
            end
        end
    end

    local call_seen = {}
    for _, fdata in ipairs(parsed_files) do
        yield()
        for _, sym in ipairs(fdata.syms) do
            if sym.kind == "function" or sym.kind == "method" then
                for lno = sym.line, math.min(sym.end_line, #fdata.lines) do
                    local line = fdata.lines[lno]
                    if not is_comment_line(line) then
                        local seg = (lno == sym.line)
                            and strip_def_header(line)
                            or line
                        for callee in seg:gmatch("([%w_]+)%s*%(") do
                            if not IGNORE_CALLS[callee] then
                                local cands = by_exact[callee]
                                    or by_short[callee]
                                if cands and #cands <= 4 then
                                    for _, dst in ipairs(cands) do
                                        if dst.id ~= sym.id then
                                            local key = sym.id
                                                .. "\0"
                                                .. dst.id
                                            if not call_seen[key] then
                                                call_seen[key] = true
                                                table.insert(edges, {
                                                    source = sym.id,
                                                    target = dst.id,
                                                    kind = "calls",
                                                    directed = true,
                                                })
                                            end
                                        end
                                    end
                                end
                            end
                        end
                    end
                end
            end
        end
    end

    local focus = nil
    if active_rel then
        local target_id = "file:" .. active_rel
        for _, n in ipairs(nodes) do
            if n.id == target_id then
                focus = target_id
                break
            end
        end
    end

    return {
        nodes = nodes,
        edges = edges,
        initial_focus = focus,
    }
end

--- Finds where `ctx.source` references `ctx.target`: the definition line
--- for `contains` edges, and call sites inside the caller's body for
--- `calls` edges.
---@param ctx GraphRefContext
---@return GraphRef[]
function M.find_references(ctx)
    local refs_mod = require("graph.refs")
    local sm, tm = ctx.source_meta, ctx.target_meta
    local refs = {}
    if ctx.kind == "contains" then
        if not ctx.reverse and tm.path and tm.line then
            local line = ctx.read_lines(tm.path)[tm.line] or ""
            local name = tm.symbol and short_name(tm.symbol)
            table.insert(refs, refs_mod.make_ref(tm.path, tm.line, line, name))
        end
        return refs
    end
    if not (sm.path and sm.line and tm.symbol) then
        return refs
    end
    local sym_cfg = (ctx.config and ctx.config.symbols) or {}
    if sym_cfg.lsp_refs ~= false then
        local exact = lsp_call_refs(ctx)
        if exact and #exact > 0 then
            return exact
        end
    end
    local lines = ctx.read_lines(sm.path)
    local short = short_name(tm.symbol)
    local pat = "%f[%w_]" .. vim.pesc(short) .. "%s*%("
    local last = math.min(sm.end_line or (sm.line + 200), #lines)
    for lnum = sm.line, last do
        local line = lines[lnum]
        local seg = lnum == sm.line and strip_def_header(line) or line
        if not is_comment_line(line) and seg:find(pat) then
            table.insert(refs, refs_mod.make_ref(sm.path, lnum, line, short))
        end
    end
    return refs
end

return M

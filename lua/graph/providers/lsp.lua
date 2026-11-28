--- LSP call-hierarchy graph provider: starting from the symbol under the
--- cursor, expands incoming and/or outgoing calls via the language server
--- (`callHierarchy/*`) into a function-level graph with exact call sites.

local lsp = require("graph.lsp")
local project = require("graph.providers.project")

local M = {
    name = "lsp",
}

--- Call sites per edge from the last scan, keyed `caller \0 callee`.
---@type table<string, { path: string, lnum: integer, col: integer }[]>
M._call_sites = {}

--- Uses the code project root so subtitles are workspace-relative.
M.find_root = project.find_root
M.to_relative = project.to_relative

---@class GraphLspSettings
---@field direction string `both`, `incoming`, or `outgoing`.
---@field depth integer Call levels expanded from the root (1-6).
---@field max_nodes integer Node cap for the expansion.
---@field timeout_ms integer Give up waiting on the server after this.

--- Returns normalized call-hierarchy settings from `cfg.lsp`.
---@param cfg table
---@return GraphLspSettings
local function settings(cfg)
    local c = (cfg and cfg.lsp) or {}
    local direction = c.direction
    if direction ~= "incoming" and direction ~= "outgoing" then
        direction = "both"
    end
    return {
        direction = direction,
        depth = math.max(1, math.min(6, tonumber(c.depth) or 2)),
        max_nodes = tonumber(c.max_nodes) or 200,
        timeout_ms = tonumber(c.timeout_ms) or 4000,
    }
end

--- Drawer options for the call-hierarchy graph.
---@param cfg table
---@return table[]
function M.get_options(cfg)
    local s = settings(cfg)
    return {
        {
            key = "direction",
            label = "Calls",
            type = "choice",
            value = s.direction,
            choices = { "both", "incoming", "outgoing" },
        },
        {
            key = "depth",
            label = "Call depth",
            type = "choice",
            value = tostring(s.depth),
            choices = { "1", "2", "3", "4" },
        },
    }
end

--- Builds a stable node ID from a symbol's file and 0-based name position.
---@param path string
---@param line0 integer
---@param char0 integer
---@return string
local function make_id(path, line0, char0)
    return string.format("%s#%d:%d", path, line0, char0)
end

--- Returns the innermost function/method in `syms` containing `lnum`.
---@param syms GraphFileSymbol[]
---@param lnum integer
---@return GraphFileSymbol|nil
local function enclosing(syms, lnum)
    local best
    for _, sym in ipairs(syms) do
        if
            (sym.kind == "function" or sym.kind == "method")
            and sym.line <= lnum
            and lnum <= sym.end_line
            and (not best or sym.line >= best.line)
        then
            best = sym
        end
    end
    return best
end

--- Expands the call graph rooted at the symbol under `ctx.anchor`, using
--- `callHierarchy/*` when the server supports it and otherwise incoming
--- calls derived from `textDocument/references` (each reference's
--- enclosing function becomes a caller). Calls `cb(graph)` once.
---@param ctx table Scan context (`root`, `config`, `anchor = { buf, cursor }`).
---@param cb fun(graph: table)
function M.scan_async(ctx, cb)
    local s = settings(ctx.config)
    local root = ctx.root
    local anchor = ctx.anchor or {}
    local bufnr = anchor.buf
    local empty = { nodes = {}, edges = {} }
    if not (bufnr and vim.api.nvim_buf_is_valid(bufnr) and anchor.cursor) then
        cb(empty)
        return
    end
    local strategy = M.strategy(bufnr)
    if not strategy then
        vim.notify(
            "graph.nvim: no language server with call hierarchy or references",
            vim.log.levels.WARN
        )
        cb(empty)
        return
    end
    local client = strategy.client
    local enc = lsp.encoding(client)
    local refs_mod = require("graph.refs")

    local nodes, edges, by_id, call_sites = {}, {}, {}, {}
    local lines_cache = {}
    local finished = false

    local function file_lines(path)
        lines_cache[path] = lines_cache[path] or refs_mod.read_lines(path)
        return lines_cache[path]
    end

    -- `sym`: { path, line, col (1-based byte), end_line, name, kind, id }.
    local function add_node(sym, is_root)
        if by_id[sym.id] then
            return sym.id, false
        end
        local rel = root and project.to_relative(root, sym.path) or nil
        local node = {
            id = sym.id,
            label = sym.name,
            subtitle = string.format("%s:%d", rel or sym.path, sym.line),
            group = sym.kind,
            kind = sym.kind,
            active = is_root == true,
            tags = { sym.kind },
            metadata = {
                path = sym.path,
                line = sym.line,
                col = sym.col,
                end_line = sym.end_line,
                symbol = sym.name,
            },
        }
        by_id[sym.id] = node
        table.insert(nodes, node)
        return sym.id, true
    end

    -- Records `caller -> callee` with call `sites` ({ path, lnum, col }),
    -- keeping each site once (a call can arrive from both directions).
    local function add_edge(caller, callee, sites)
        if caller == callee then
            return
        end
        local key = caller .. "\0" .. callee
        if not call_sites[key] then
            call_sites[key] = {}
            table.insert(edges, {
                source = caller,
                target = callee,
                kind = "calls",
                directed = true,
            })
        end
        local list = call_sites[key]
        for _, site in ipairs(sites) do
            local dup = false
            for _, have in ipairs(list) do
                if have.lnum == site.lnum and have.col == site.col then
                    dup = true
                    break
                end
            end
            if not dup then
                table.insert(list, site)
            end
        end
        table.sort(list, function(x, y)
            return x.lnum < y.lnum or (x.lnum == y.lnum and x.col < y.col)
        end)
    end

    local function finish()
        if finished then
            return
        end
        finished = true
        M._call_sites = call_sites
        cb({
            nodes = nodes,
            edges = edges,
            initial_focus = nodes[1] and nodes[1].id or nil,
        })
    end

    local function site_of(path, range)
        local lnum = range.start.line + 1
        return {
            path = path,
            lnum = lnum,
            col = lsp.byte_col(
                file_lines(path)[lnum],
                range.start.character,
                enc
            ),
        }
    end

    -- Breadth-first expansion; `expand_one(item, done, visit)` queries one
    -- frontier entry and calls `visit(next_item)` for nodes to grow from.
    local function bfs(root_item, expand_one)
        local function level(frontier, depth)
            if depth > s.depth or #frontier == 0 or #nodes >= s.max_nodes then
                finish()
                return
            end
            local next_frontier, pending = {}, 0
            local function visit(item, is_new)
                if is_new and #nodes < s.max_nodes then
                    table.insert(next_frontier, item)
                end
            end
            local function done_one()
                pending = pending - 1
                if pending == 0 and not finished then
                    level(next_frontier, depth + 1)
                end
            end
            for _, item in ipairs(frontier) do
                pending = pending + expand_one(item, done_one, visit)
            end
            if pending == 0 then
                finish()
            end
        end
        level({ root_item }, 1)
    end

    local line_text = vim.api.nvim_buf_get_lines(
        bufnr,
        anchor.cursor[1] - 1,
        anchor.cursor[1],
        false
    )[1] or ""
    local position = {
        line = anchor.cursor[1] - 1,
        character = lsp.lsp_character(line_text, anchor.cursor[2], enc),
    }
    local buf_uri = vim.uri_from_bufnr(bufnr)

    if strategy.kind == "hierarchy" then
        local function from_item(item)
            local path = lsp.uri_to_path(item.uri)
            local sel = (item.selectionRange or item.range).start
            local lnum = sel.line + 1
            return {
                id = make_id(path, sel.line, sel.character),
                path = path,
                line = lnum,
                col = lsp.byte_col(file_lines(path)[lnum], sel.character, enc),
                end_line = item.range["end"].line + 1,
                name = item.name,
                kind = lsp.symbol_kind(item.kind) or "symbol",
                item = item,
            }
        end
        local function expand_one(sym, done_one, visit)
            local sent = 0
            local function handle(calls, outgoing)
                if finished then
                    return
                end
                for _, call in ipairs(calls or {}) do
                    if #nodes >= s.max_nodes then
                        break
                    end
                    local other = from_item(outgoing and call.to or call.from)
                    local id, is_new = add_node(other)
                    visit(other, is_new)
                    -- `fromRanges` are always in the caller's document.
                    local caller = outgoing and sym or other
                    local sites = {}
                    for _, r in ipairs(call.fromRanges or {}) do
                        table.insert(sites, site_of(caller.path, r))
                    end
                    if outgoing then
                        add_edge(sym.id, id, sites)
                    else
                        add_edge(id, sym.id, sites)
                    end
                end
                done_one()
            end
            for _, dir in ipairs({ "outgoing", "incoming" }) do
                local wanted = s.direction == "both" or s.direction == dir
                if wanted then
                    sent = sent + 1
                    lsp.request(
                        client,
                        "callHierarchy/" .. dir .. "Calls",
                        { item = sym.item },
                        bufnr,
                        function(_, calls)
                            handle(calls, dir == "outgoing")
                        end
                    )
                end
            end
            return sent
        end
        lsp.request(
            client,
            "textDocument/prepareCallHierarchy",
            { textDocument = { uri = buf_uri }, position = position },
            bufnr,
            function(err, items)
                if finished then
                    return
                end
                if err or type(items) ~= "table" or #items == 0 then
                    vim.notify(
                        "graph.nvim: no callable symbol under the cursor",
                        vim.log.levels.WARN
                    )
                    finish()
                    return
                end
                local root_sym = from_item(items[1])
                add_node(root_sym, true)
                bfs(root_sym, expand_one)
            end
        )
    else
        -- References fallback: callers only.
        if s.direction == "outgoing" then
            vim.notify(
                "graph.nvim: outgoing calls need a server with call "
                    .. "hierarchy; showing callers",
                vim.log.levels.INFO
            )
        end
        local symbols = require("graph.providers.symbols")
        local syms_cache = {}
        local function syms_of(path)
            syms_cache[path] = syms_cache[path]
                or symbols.file_symbols(path, file_lines(path))
            return syms_cache[path]
        end
        local function to_sym(path, def)
            return {
                id = make_id(path, def.line - 1, def.col - 1),
                path = path,
                line = def.line,
                col = def.col,
                end_line = def.end_line,
                name = def.name,
                kind = def.kind,
            }
        end
        local buf_path = vim.api.nvim_buf_get_name(bufnr)
        local root_def = enclosing(syms_of(buf_path), anchor.cursor[1])
        if not root_def then
            vim.notify(
                "graph.nvim: cursor is not inside a function",
                vim.log.levels.WARN
            )
            finish()
            return
        end
        local root_sym = to_sym(buf_path, root_def)
        add_node(root_sym, true)
        local function expand_one(sym, done_one, visit)
            local name_line = file_lines(sym.path)[sym.line] or ""
            -- Point at the last name segment: for `M.refresh` the column
            -- starts at `M`, whose references are the whole module.
            local short = sym.name:match("([%w_]+)$") or sym.name
            local col = name_line:find(short, sym.col, true) or sym.col
            lsp.request(
                client,
                "textDocument/references",
                {
                    textDocument = { uri = lsp.path_to_uri(sym.path) },
                    position = {
                        line = sym.line - 1,
                        character = lsp.lsp_character(name_line, col - 1, enc),
                    },
                    context = { includeDeclaration = false },
                },
                bufnr,
                function(_, locations)
                    if finished then
                        return
                    end
                    for _, loc in ipairs(locations or {}) do
                        if #nodes >= s.max_nodes then
                            break
                        end
                        local path = lsp.uri_to_path(loc.uri)
                        local site = site_of(path, loc.range)
                        local def = enclosing(syms_of(path), site.lnum)
                        if def then
                            local caller = to_sym(path, def)
                            local id, is_new = add_node(caller)
                            visit(caller, is_new)
                            add_edge(id, sym.id, { site })
                        end
                    end
                    done_one()
                end
            )
            return 1
        end
        bfs(root_sym, expand_one)
    end

    -- Return what we have if the server is slow; late replies are ignored.
    vim.defer_fn(finish, s.timeout_ms)
end

--- Picks how to build the call graph for `bufnr`: `hierarchy` when an
--- attached server supports call hierarchy, `references` (incoming only)
--- when it only supports references, or `nil`.
---@param bufnr integer
---@return { kind: string, client: vim.lsp.Client }|nil
function M.strategy(bufnr)
    local hier = lsp.clients("textDocument/prepareCallHierarchy", {
        bufnr = bufnr,
    })[1]
    if hier then
        return { kind = "hierarchy", client = hier }
    end
    local refs = lsp.clients("textDocument/references", { bufnr = bufnr })[1]
    if refs then
        return { kind = "references", client = refs }
    end
    return nil
end

--- Synchronous scan for callers without async support (waits for the
--- server up to the configured timeout).
---@param ctx table
---@return table
function M.scan(ctx)
    local result
    M.scan_async(ctx, function(graph)
        result = graph
    end)
    local timeout = settings(ctx.config).timeout_ms + 100
    vim.wait(timeout, function()
        return result ~= nil
    end, 10)
    return result or { nodes = {}, edges = {} }
end

--- Returns the exact call sites recorded for `ctx.source -> ctx.target`.
---@param ctx GraphRefContext
---@return GraphRef[]
function M.find_references(ctx)
    local sites = M._call_sites[ctx.source .. "\0" .. ctx.target] or {}
    local refs_mod = require("graph.refs")
    local out = {}
    for _, site in ipairs(sites) do
        local line = refs_mod.read_lines(site.path)[site.lnum] or ""
        local ref = refs_mod.make_ref(site.path, site.lnum, line)
        ref.col = site.col
        table.insert(out, ref)
    end
    return out
end

return M

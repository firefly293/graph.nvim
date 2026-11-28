--- Edge reference lookup and navigation: finds where an edge's source node
--- references its target (an import, `[[wikilink]]`, call site, ...) and
--- jumps there, offering a picker when there are several.

local window_mod = require("graph.window")

local M = {}

--- Maximum lines read from a file when searching for references.
local MAX_LINES = 20000

---@class GraphRef
---@field path string Absolute file path.
---@field lnum integer 1-based line number.
---@field col integer 1-based column.
---@field text string Line text (trimmed) for previews.

---@class GraphRefContext
---@field root string|nil Workspace root.
---@field source string Referencing node ID.
---@field target string Referenced node ID.
---@field kind string|nil Edge kind (`import`, `wikilink`, `calls`, ...).
---@field source_meta table Source node metadata (`path`, `line`, ...).
---@field target_meta table Target node metadata.
---@field config GraphConfig Session config.
---@field read_lines fun(path: string): string[] Reads a file or its buffer.
---@field reverse boolean Checking the edge backwards (mutual links); finders
---should then return only exact matches, never loose text fallbacks.

--- Resolves `path` to a comparable form, following symlinks (e.g. macOS
--- `/var` -> `/private/var`) so buffer names match the files they edit.
---@param path string
---@return string
local function canonical(path)
    return (vim.uv or vim.loop).fs_realpath(path) or vim.fs.normalize(path)
end

--- Returns the lines of `path`, preferring a loaded buffer so unsaved edits
--- are searched too.
---@param path string
---@return string[]
function M.read_lines(path)
    if type(path) ~= "string" or path == "" then
        return {}
    end
    local want = canonical(path)
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        if
            vim.api.nvim_buf_is_loaded(buf)
            and vim.bo[buf].buftype == ""
            and canonical(vim.api.nvim_buf_get_name(buf)) == want
        then
            return vim.api.nvim_buf_get_lines(buf, 0, MAX_LINES, false)
        end
    end
    local ok, lines = pcall(vim.fn.readfile, path, "", MAX_LINES)
    return ok and lines or {}
end

--- Builds a reference record for line `lnum` of `path`, placing the column
--- at the first occurrence of `needle` (or the first non-blank).
---@param path string
---@param lnum integer
---@param line string
---@param needle? string
---@return GraphRef
function M.make_ref(path, lnum, line, needle)
    local col = needle and needle ~= "" and line:find(needle, 1, true)
        or line:find("%S")
        or 1
    return {
        path = path,
        lnum = lnum,
        col = col,
        text = vim.trim(line),
    }
end

--- Plain-text fallback: lines of `path` mentioning `needle`.
---@param path string|nil
---@param needle string|nil
---@param read fun(path: string): string[]
---@return GraphRef[]
local function text_search(path, needle, read)
    if not path or not needle or needle == "" then
        return {}
    end
    local refs = {}
    for lnum, line in ipairs(read(path)) do
        if line:find(needle, 1, true) then
            table.insert(refs, M.make_ref(path, lnum, line, needle))
        end
    end
    return refs
end

--- Finds references for one direction of an edge.
---@param provider GraphProvider|nil
---@param ctx GraphRefContext
---@return GraphRef[]
local function find_one(provider, ctx)
    if provider and provider.find_references then
        local ok, refs = pcall(provider.find_references, ctx)
        if ok and type(refs) == "table" then
            return refs
        end
    end
    if ctx.reverse then
        return {}
    end
    local stem = vim.fn.fnamemodify(ctx.target, ":t:r")
    return text_search(ctx.source_meta.path, stem, ctx.read_lines)
end

--- Resolves where an `edge_action` event's source references its target,
--- also checking the reverse direction (mutual links are merged into one
--- edge). Results are de-duplicated and forward references come first.
---@param session table Active graph session.
---@param ev table Decoded `edge_action` event.
---@return GraphRef[]
function M.find(session, ev)
    local refs, seen = {}, {}
    local function add_all(list)
        for _, ref in ipairs(list) do
            local key = ref.path .. ":" .. ref.lnum
            if not seen[key] then
                seen[key] = true
                table.insert(refs, ref)
            end
        end
    end
    local function ctx_for(src, dst, src_meta, dst_meta, reverse)
        return {
            reverse = reverse,
            root = session.root,
            source = src,
            target = dst,
            kind = ev.kind,
            source_meta = type(src_meta) == "table" and src_meta or {},
            target_meta = type(dst_meta) == "table" and dst_meta or {},
            config = session.cfg,
            read_lines = M.read_lines,
        }
    end
    add_all(
        find_one(
            session.provider,
            ctx_for(
                ev.source,
                ev.target,
                ev.source_metadata,
                ev.target_metadata,
                false
            )
        )
    )
    add_all(
        find_one(
            session.provider,
            ctx_for(
                ev.target,
                ev.source,
                ev.target_metadata,
                ev.source_metadata,
                true
            )
        )
    )
    return refs
end

--- Fills the quickfix list with `refs` under `title`.
---@param refs GraphRef[]
---@param title string
local function set_quickfix(refs, title)
    local items = {}
    for _, ref in ipairs(refs) do
        table.insert(items, {
            filename = ref.path,
            lnum = ref.lnum,
            col = ref.col,
            text = ref.text,
        })
    end
    vim.fn.setqflist({}, " ", { title = title, items = items })
end

--- Opens `ref` in `origin` with `action`.
---@param origin integer|nil
---@param ref GraphRef
---@param action string
local function open_ref(origin, ref, action)
    window_mod.open_file(origin, ref.path, action, {
        line = ref.lnum,
        col = ref.col,
    })
end

---@class GraphRefPresentOpts
---@field title string Picker prompt / quickfix title (e.g. `a → b`).
---@field origin? integer Window to open files from.
---@field action? string `open`, `vsplit`, `split`, or `tab`.
---@field multiple? string `picker` (default), `quickfix`, or `first`.
---@field fallback_path? string Opened when no reference is found.
---@field cwd? string Prefix stripped from paths in picker entries.

--- Navigates to `refs`: one is opened directly; several go to the quickfix
--- list and then a picker (`multiple = "picker"`), the first match
--- (`"quickfix"`/`"first"`). With none, `fallback_path` is opened.
---@param refs GraphRef[]
---@param opts GraphRefPresentOpts
function M.present(refs, opts)
    local action = opts.action or "open"
    if action == "select" then
        return
    end
    if #refs == 0 then
        if opts.fallback_path then
            window_mod.open_file(opts.origin, opts.fallback_path, action)
        end
        vim.notify(
            "graph.nvim: no reference found for " .. opts.title,
            vim.log.levels.INFO
        )
        return
    end
    if #refs == 1 then
        open_ref(opts.origin, refs[1], action)
        return
    end

    set_quickfix(refs, "graph.nvim: " .. opts.title)
    local multiple = opts.multiple or "picker"
    if multiple ~= "picker" then
        open_ref(opts.origin, refs[1], action)
        if multiple == "quickfix" then
            vim.notify(
                string.format(
                    "graph.nvim: %d references in quickfix (:cnext)",
                    #refs
                ),
                vim.log.levels.INFO
            )
        end
        return
    end

    local cwd = opts.cwd and (vim.fs.normalize(opts.cwd) .. "/") or nil
    vim.ui.select(refs, {
        prompt = opts.title,
        format_item = function(ref)
            local path = ref.path
            if cwd and path:sub(1, #cwd) == cwd then
                path = path:sub(#cwd + 1)
            end
            return string.format("%s:%d  %s", path, ref.lnum, ref.text)
        end,
    }, function(choice)
        if choice then
            open_ref(opts.origin, choice, action)
        end
    end)
end

return M

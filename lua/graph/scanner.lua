--- Asynchronous non-blocking workspace file discovery and mtime-cached reads.

local M = {}

local uv = vim.uv or vim.loop

local MAX_CONCURRENT_READS = 32
local WALK_DIRS_PER_TICK = 16

local OBSIDIAN_IGNORE = {
    [".git"] = true,
    [".obsidian"] = true,
    [".trash"] = true,
    node_modules = true,
}

local OBSIDIAN_NOTE_EXTS = {
    md = true,
    markdown = true,
}

local SYMBOL_CODE_EXTS = {
    rs = true,
    lua = true,
    py = true,
    js = true,
    jsx = true,
    ts = true,
    tsx = true,
    mjs = true,
    cjs = true,
    go = true,
    c = true,
    h = true,
    cpp = true,
    hpp = true,
    cc = true,
}

--- Normalizes slashes and resolves `.` / `..` in a relative path.
---@param path string
---@return string
local function normalize_rel(path)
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

--- Extracts lowercase file extension without leading dot.
---@param rel string
---@return string
local function ext_of(rel)
    local base = rel:match("([^/]+)$") or rel
    local _, ext = base:match("^(.+)%.([^%.]+)$")
    return ext and ext:lower() or ""
end

--- Builds a case-insensitive lookup set from string list.
---@param list string[]|nil
---@return table<string, boolean>
local function to_lower_set(list)
    local set = {}
    for _, item in ipairs(list or {}) do
        if type(item) == "string" and item ~= "" then
            set[item:lower()] = true
        end
    end
    return set
end

--- Allocates a blank per-session scan cache.
---@return table
function M.new_cache()
    return {
        files = nil,
        files_set = {},
        entries = {},
        parsed = {},
    }
end

--- Longest stretch a sliced scan holds the main loop before pausing.
local SLICE_NS = 8e6

--- Runs `fn(yield)` in slices so the editor stays responsive: whenever it
--- calls `yield()` after its time slice is used up, it pauses and resumes on
--- a later main-loop tick. Stops silently once `is_cancelled()`.
---@param fn fun(yield: fun()): any
---@param is_cancelled fun(): boolean
---@param cb fun(result: any)
function M.run_sliced(fn, is_cancelled, cb)
    local started = 0
    local co = coroutine.create(fn)
    local function yield()
        if uv.hrtime() - started > SLICE_NS then
            coroutine.yield()
        end
    end
    local function step()
        if is_cancelled() then
            return
        end
        started = uv.hrtime()
        local ok, result = coroutine.resume(co, yield)
        if not ok then
            error(debug.traceback(co, result), 0)
        elseif coroutine.status(co) == "dead" then
            cb(result)
        else
            -- A timer, unlike `vim.schedule`, lets pending input run first.
            vim.defer_fn(step, 1)
        end
    end
    step()
end

--- Returns `parse()` for `key`, reusing the result stored in `ctx.parsed`
--- while the text it came from is unchanged. Results must not be modified.
---@generic T
---@param ctx table Scan context.
---@param key string
---@param text string
---@param parse fun(): T
---@return T
function M.memo(ctx, key, text, parse)
    local store = ctx.parsed
    if type(store) ~= "table" then
        return parse()
    end
    local hit = store[key]
    if not hit or hit.text ~= text then
        hit = { text = text, value = parse() }
        store[key] = hit
    end
    return hit.value
end

--- Walks `root` asynchronously using chunked `uv.fs_scandir` batches.
---@param root string
---@param opts table
---@param is_cancelled fun(): boolean
---@param cb fun(files: string[])
local function async_walk(root, opts, is_cancelled, cb)
    local stack = { "" }
    local files = {}
    local max_files = opts.max_files or 1000
    local ignore_set = opts.ignore_set or {}
    local ext_set = opts.ext_set

    local function step()
        if is_cancelled() then
            return
        end
        local processed = 0
        while
            #stack > 0
            and processed < WALK_DIRS_PER_TICK
            and #files < max_files
        do
            processed = processed + 1
            local rel_dir = table.remove(stack)
            local abs_dir = rel_dir == "" and root or (root .. "/" .. rel_dir)
            local handle = uv.fs_scandir(abs_dir)
            if handle then
                local subdirs = {}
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
                            table.insert(subdirs, name)
                        end
                    elseif kind == "file" then
                        local rel = rel_dir == ""
                            and name
                            or (rel_dir .. "/" .. name)
                        rel = normalize_rel(rel)
                        if not ext_set or ext_set[ext_of(rel)] then
                            table.insert(files, rel)
                            if #files >= max_files then
                                break
                            end
                        end
                    end
                end
                table.sort(subdirs, function(a, b)
                    return a > b
                end)
                for _, d in ipairs(subdirs) do
                    local child = rel_dir == "" and d or (rel_dir .. "/" .. d)
                    table.insert(stack, child)
                end
            end
        end

        if #stack > 0 and #files < max_files then
            vim.schedule(step)
        else
            table.sort(files)
            cb(files)
        end
    end

    vim.schedule(step)
end

--- Filters `rel_files` concurrently via `uv.fs_stat` keeping existing files.
---@param root string
---@param rel_files string[]
---@param is_cancelled fun(): boolean
---@param cb fun(existing: string[])
local function async_filter_existing(root, rel_files, is_cancelled, cb)
    if #rel_files == 0 then
        cb({})
        return
    end
    local keep = {}
    local next_idx = 1
    local in_flight = 0
    local done = false

    local function pump()
        if done or is_cancelled() then
            return
        end
        while in_flight < MAX_CONCURRENT_READS and next_idx <= #rel_files do
            local rel = rel_files[next_idx]
            next_idx = next_idx + 1
            in_flight = in_flight + 1
            uv.fs_stat(root .. "/" .. rel, function(err, stat)
                vim.schedule(function()
                    in_flight = in_flight - 1
                    if is_cancelled() then
                        return
                    end
                    if not err and stat and stat.type == "file" then
                        table.insert(keep, rel)
                    end
                    if next_idx > #rel_files and in_flight == 0 and not done
                    then
                        done = true
                        table.sort(keep)
                        cb(keep)
                    else
                        pump()
                    end
                end)
            end)
        end
    end

    pump()
end

--- Discovers workspace files non-blockingly via `git ls-files` or `uv` walk.
---@param provider_name string
---@param root string
---@param cfg table
---@param is_cancelled fun(): boolean
---@param cb fun(files: string[])
function M.async_list_files(provider_name, root, cfg, is_cancelled, cb)
    local clean_root = norm_abs(root)
    local proj_cfg = cfg.project or {}
    local max_files = proj_cfg.max_files or 1000

    if provider_name == "obsidian" then
        async_walk(clean_root, {
            max_files = math.max(max_files, 5000),
            ignore_set = OBSIDIAN_IGNORE,
            ext_set = nil,
        }, is_cancelled, cb)
        return
    end

    local ext_set = to_lower_set(proj_cfg.extensions)
    local ignore_set = to_lower_set(proj_cfg.ignore_dirs)
    local use_git = proj_cfg.use_git ~= false
        and vim.fn.executable("git") == 1

    if use_git then
        vim.system(
            {
                "git",
                "-C",
                clean_root,
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
            },
            { text = true },
            function(res)
                vim.schedule(function()
                    if is_cancelled() then
                        return
                    end
                    if res.code == 0 and type(res.stdout) == "string" then
                        local cands = {}
                        for line in res.stdout:gmatch("[^\r\n]+") do
                            local rel = normalize_rel(line)
                            if ext_set[ext_of(rel)] then
                                table.insert(cands, rel)
                                if #cands >= max_files then
                                    break
                                end
                            end
                        end
                        async_filter_existing(
                            clean_root,
                            cands,
                            is_cancelled,
                            cb
                        )
                        return
                    end
                    async_walk(clean_root, {
                        max_files = max_files,
                        ignore_set = ignore_set,
                        ext_set = ext_set,
                    }, is_cancelled, cb)
                end)
            end
        )
        return
    end

    async_walk(clean_root, {
        max_files = max_files,
        ignore_set = ignore_set,
        ext_set = ext_set,
    }, is_cancelled, cb)
end

--- Reads up to `max_read` bytes of `abs_path` asynchronously via `vim.uv`.
---@param abs_path string
---@param max_read integer
---@param stat table
---@param cb fun(text: string)
local function uv_read_head(abs_path, max_read, stat, cb)
    local want = math.min(stat.size or 0, max_read)
    if want <= 0 then
        cb("")
        return
    end
    uv.fs_open(abs_path, "r", 438, function(err_open, fd)
        if err_open or not fd then
            cb("")
            return
        end
        uv.fs_read(fd, want, 0, function(err_read, data)
            uv.fs_close(fd, function() end)
            cb((not err_read and type(data) == "string") and data or "")
        end)
    end)
end

--- Selects the subset of discovered files whose contents a provider parses.
---@param provider_name string
---@param rel_files string[]
---@param cfg table
---@return string[]
local function readable_subset(provider_name, rel_files, cfg)
    if provider_name == "obsidian" then
        local notes = {}
        for _, rel in ipairs(rel_files) do
            if OBSIDIAN_NOTE_EXTS[ext_of(rel)] then
                table.insert(notes, rel)
            end
        end
        return notes
    end
    if provider_name == "symbols" then
        local sym_cfg = cfg.symbols or {}
        local limit = sym_cfg.max_files or 120
        local code = {}
        for _, rel in ipairs(rel_files) do
            if SYMBOL_CODE_EXTS[ext_of(rel)] then
                table.insert(code, rel)
                if #code >= limit then
                    break
                end
            end
        end
        return code
    end
    return rel_files
end

--- Checks mtime/size equality between two `uv.fs_stat` tables.
---@param cached table|nil
---@param stat table
---@return boolean
local function mtime_matches(cached, stat)
    if not cached or not stat or not stat.mtime then
        return false
    end
    return cached.sec == stat.mtime.sec
        and cached.nsec == stat.mtime.nsec
        and cached.size == stat.size
end

--- Reads files with bounded async concurrency and an mtime cache.
---@param root string
---@param rel_files string[]
---@param max_read integer
---@param cache table
---@param dirty_set table<string, boolean>|nil
---@param is_cancelled fun(): boolean
---@param cb fun(file_cache: table<string, string>)
function M.async_read_files(
    root,
    rel_files,
    max_read,
    cache,
    dirty_set,
    is_cancelled,
    cb
)
    local clean_root = norm_abs(root)
    local file_cache = {}
    local queue = {}

    for _, rel in ipairs(rel_files) do
        local abs = clean_root .. "/" .. rel
        local entry = cache.entries[abs]
        if dirty_set and not dirty_set[rel] and entry then
            file_cache[abs] = entry.text
        else
            table.insert(queue, { rel = rel, abs = abs })
        end
    end

    if #queue == 0 then
        cb(file_cache)
        return
    end

    local next_idx = 1
    local in_flight = 0
    local finished = false

    local function pump()
        if finished or is_cancelled() then
            return
        end
        while in_flight < MAX_CONCURRENT_READS and next_idx <= #queue do
            local item = queue[next_idx]
            next_idx = next_idx + 1
            in_flight = in_flight + 1

            uv.fs_stat(item.abs, function(err, stat)
                if err or not stat or stat.type ~= "file" then
                    cache.entries[item.abs] = nil
                    file_cache[item.abs] = ""
                    vim.schedule(function()
                        in_flight = in_flight - 1
                        if next_idx > #queue and in_flight == 0 and not finished
                        then
                            finished = true
                            cb(file_cache)
                        else
                            pump()
                        end
                    end)
                    return
                end

                local prev = cache.entries[item.abs]
                if mtime_matches(prev, stat) then
                    file_cache[item.abs] = prev.text
                    vim.schedule(function()
                        in_flight = in_flight - 1
                        if next_idx > #queue and in_flight == 0 and not finished
                        then
                            finished = true
                            cb(file_cache)
                        else
                            pump()
                        end
                    end)
                    return
                end

                uv_read_head(item.abs, max_read, stat, function(text)
                    local mt = stat.mtime or { sec = 0, nsec = 0 }
                    cache.entries[item.abs] = {
                        sec = mt.sec,
                        nsec = mt.nsec,
                        size = stat.size or 0,
                        text = text,
                    }
                    file_cache[item.abs] = text
                    vim.schedule(function()
                        in_flight = in_flight - 1
                        if next_idx > #queue and in_flight == 0 and not finished
                        then
                            finished = true
                            cb(file_cache)
                        else
                            pump()
                        end
                    end)
                end)
            end)
        end
    end

    pump()
end

--- Runs a non-blocking scan pipeline using cached lists/mtimes where valid.
---@param provider GraphProvider
---@param ctx { root: string, active_path?: string, config: table }
---@param cache table
---@param opts? table Optional `{ dirty_paths, is_cancelled }` settings.
---@param cb fun(graph_input: table)
function M.scan_async(provider, ctx, cache, opts, cb)
    opts = opts or {}
    local is_cancelled = opts.is_cancelled or function() return false end
    if provider.scan_async then
        provider.scan_async(ctx, function(result)
            if not is_cancelled() then
                cb(result)
            end
        end)
        return
    end
    if
        provider.name ~= "project"
        and provider.name ~= "obsidian"
        and provider.name ~= "symbols"
        and provider.name ~= "diff"
    then
        vim.schedule(function()
            if not is_cancelled() then
                cb(provider.scan(ctx))
            end
        end)
        return
    end
    local cfg = ctx.config or require("graph.config").get()
    local root = norm_abs(ctx.root)
    local max_read = (cfg.project and cfg.project.max_read_bytes) or 65536
    local dirty = opts.dirty_paths

    local function after_files(files)
        if is_cancelled() then
            return
        end
        cache.files = files
        cache.files_set = {}
        for _, rel in ipairs(files) do
            cache.files_set[rel] = true
        end

        local to_read = readable_subset(provider.name, files, cfg)
        M.async_read_files(
            root,
            to_read,
            max_read,
            cache,
            dirty,
            is_cancelled,
            function(file_cache)
                if is_cancelled() then
                    return
                end
                M.run_sliced(function(yield)
                    return provider.scan({
                        root = root,
                        active_path = ctx.active_path,
                        config = cfg,
                        files = files,
                        file_cache = file_cache,
                        parsed = cache.parsed,
                        yield = yield,
                    })
                end, is_cancelled, cb)
            end
        )
    end

    local can_reuse_list = type(cache.files) == "table" and dirty ~= nil
    if can_reuse_list then
        for rel in pairs(dirty) do
            if not cache.files_set[rel] then
                can_reuse_list = false
                break
            end
        end
    end

    if can_reuse_list then
        after_files(cache.files)
    else
        M.async_list_files(provider.name, root, cfg, is_cancelled, after_files)
    end
end

return M

--- Terminal process lifecycle and bidirectional NDJSON IPC session manager.

local binary = require("graph.binary")
local config_mod = require("graph.config")
local diff_mod = require("graph.diff")
local project_config = require("graph.project_config")
local providers = require("graph.providers")
local refs_mod = require("graph.refs")
local diagnostics = require("graph.diagnostics")
local git_mod = require("graph.git")
local layout_mod = require("graph.layout")
local scanner = require("graph.scanner")
local theme_mod = require("graph.theme")
local window_mod = require("graph.window")

local M = {}

local uv = vim.uv or vim.loop

--- Delay coalescing bursts of `DiagnosticChanged` into one engine update.
local DIAGNOSTIC_DEBOUNCE_MS = 150

--- Delay coalescing save/focus bursts before querying `git status`.
local GIT_DEBOUNCE_MS = 250

---@class GraphSession
---@field id integer Monotonic session counter.
---@field cfg GraphConfig Effective session configuration.
---@field provider GraphProvider|nil Active data provider (`nil` in demo mode).
---@field root string|nil Workspace root path.
---@field anchor { buf: integer, cursor: integer[] } Buffer and cursor the
---graph was opened from.
---@field win_handle GraphWindowHandle Terminal window handle.
---@field job_id integer|nil Neovim terminal job ID.
---@field keep_open boolean Whether node activation keeps the graph open.
---@field demo boolean Whether running in `--demo` mode.
---@field paths table<string, string> Temporary IPC file paths.
---@field events_offset integer Byte offset read in `events.ndjson`.
---@field events_pending string Partial NDJSON line buffer.
---@field fs_watcher userdata|nil `uv_fs_event_t` watching `events.ndjson`.
---@field poll_timer userdata|nil Fallback `uv_timer_t` polling events.
---@field save_timer userdata|nil Debounce timer for `BufWritePost` rescans.
---@field augroup integer|nil Autocmd group ID for live hooks.
---@field hover_augroup integer|nil Autocmd group ID scoping mousemoveevent.
---@field theme_augroup integer|nil Autocmd group ID for colorscheme sync.
---@field diag_augroup integer|nil Autocmd group ID for diagnostics sync.
---@field git_augroup integer|nil Autocmd group ID for git status sync.
---@field prev_mousemoveevent boolean|nil Original `vim.o.mousemoveevent` value.
---@field scan_cache table Per-session mtime/file cache for incremental scans.
---@field scan_gen integer Generation token cancelling stale async scans.
---@field last_graph table|nil Last sent GraphInput snapshot for diffing.
---@field dirty_paths table<string, boolean> Queued relative paths from save.
---@field restore_layout boolean Place the next full graph as last saved.
---@field stopped boolean Guard preventing double cleanup.

---@type GraphSession|nil
local active_session = nil
local session_seq = 0

--- Writes `text` to `path` via `vim.uv`.
---@param path string
---@param text string
local function write_text(path, text)
    local fd = assert(uv.fs_open(path, "w", 420), "failed to open " .. path)
    uv.fs_write(fd, text, 0)
    uv.fs_close(fd)
end

--- Appends a single line to `path` via `vim.uv`.
---@param path string
---@param line string
local function append_line(path, line)
    local fd = uv.fs_open(path, "a", 420)
    if not fd then
        return
    end
    uv.fs_write(fd, line .. "\n", -1)
    uv.fs_close(fd)
end

--- Stops and closes a `vim.uv` handle safely.
---@param handle userdata|nil
local function close_uv(handle)
    if not handle then
        return
    end
    pcall(function()
        if not handle:is_closing() then
            handle:stop()
            handle:close()
        end
    end)
end

--- Converts a path to relative ID within `session.root`, or `nil` if outside.
---@param session GraphSession
---@param abs_path string|nil
---@return string|nil
local function to_rel_id(session, abs_path)
    if not session.root or not abs_path or abs_path == "" then
        return nil
    end
    if session.provider and session.provider.to_relative then
        return session.provider.to_relative(session.root, abs_path)
    end
    local clean_root = session.root:gsub("\\", "/"):gsub("/+$", "")
    local clean_path = abs_path:gsub("\\", "/")
    local prefix = clean_root .. "/"
    if clean_path:sub(1, #prefix) == prefix then
        return clean_path:sub(#prefix + 1)
    end
    return nil
end

--- Builds the engine config payload for `--config`, preventing double borders
--- when Neovim draws its own floating window border and applying per-layout
--- `window.<mode>.show_border` overrides (splits default to borderless).
---@param cfg GraphConfig
---@param provider GraphProvider|nil
---@param win_handle GraphWindowHandle
---@return table
local function build_engine_config(cfg, provider, win_handle)
    local engine_cfg = vim.deepcopy(cfg.engine or {})
    engine_cfg.theme = theme_mod.resolve(cfg, win_handle.win)
    engine_cfg.ui = engine_cfg.ui or {}
    if win_handle.has_nvim_border and engine_cfg.ui.show_border == nil then
        engine_cfg.ui.show_border = false
    end
    local layout = win_handle.mode ~= "float" and cfg.window[win_handle.mode]
    if type(layout) == "table" and layout.show_border ~= nil then
        engine_cfg.ui.show_border = layout.show_border
    end
    local opts = provider and provider.get_options and provider.get_options(cfg)
        or {}
    engine_cfg.provider = {
        active = provider and provider.name or "demo",
        available = providers.list(),
        options = opts,
    }
    return engine_cfg
end

--- Tears down `session`, releasing watchers, timers, autocmds, and temp files.
---@param session GraphSession|nil
local function cleanup_session(session)
    if not session or session.stopped then
        return
    end
    session.stopped = true

    if active_session and active_session.id == session.id then
        active_session = nil
    end

    close_uv(session.fs_watcher)
    close_uv(session.poll_timer)
    close_uv(session.save_timer)
    session.fs_watcher = nil
    session.poll_timer = nil
    session.save_timer = nil

    if session.augroup then
        pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
        session.augroup = nil
    end

    if session.hover_augroup then
        pcall(vim.api.nvim_del_augroup_by_id, session.hover_augroup)
        session.hover_augroup = nil
    end

    if session.theme_augroup then
        pcall(vim.api.nvim_del_augroup_by_id, session.theme_augroup)
        session.theme_augroup = nil
    end

    if session.diag_augroup then
        pcall(vim.api.nvim_del_augroup_by_id, session.diag_augroup)
        session.diag_augroup = nil
    end

    if session.git_augroup then
        pcall(vim.api.nvim_del_augroup_by_id, session.git_augroup)
        session.git_augroup = nil
    end

    if session.prev_mousemoveevent ~= nil then
        vim.o.mousemoveevent = session.prev_mousemoveevent
        session.prev_mousemoveevent = nil
    end

    if session.job_id and session.job_id > 0 then
        pcall(vim.fn.jobstop, session.job_id)
    end

    window_mod.close(session.win_handle)

    for _, path in pairs(session.paths) do
        pcall(uv.fs_unlink, path)
    end
end

--- Dispatches a single decoded `EngineEvent` from `events.ndjson`.
---@param session GraphSession
---@param ev table
local function handle_engine_event(session, ev)
    if session.stopped or type(ev) ~= "table" then
        return
    end
    if ev.event == "node_action" then
        local path = ev.metadata and ev.metadata.path or ev.id
        local action = ev.action or "open"
        local origin = session.win_handle.origin_win

        if session.provider and session.provider.on_action then
            local handled = session.provider.on_action(ev, {
                session = session,
                send = M.send,
                refresh = M.refresh,
                close = function()
                    cleanup_session(session)
                end,
            })
            if handled then
                return
            end
        end

        if not session.keep_open and action ~= "select" then
            cleanup_session(session)
        end
        if type(path) == "string" and path ~= "" then
            local pos = type(ev.metadata) == "table" and {
                line = ev.metadata.line,
                col = ev.metadata.col,
            } or nil
            window_mod.open_file(origin, path, action, pos)
        end
    elseif ev.event == "edge_action" then
        local action = ev.action or "open"
        local origin = session.win_handle.origin_win
        local refs = refs_mod.find(session, ev)
        local src_meta = type(ev.source_metadata) == "table"
                and ev.source_metadata
            or {}
        local opts = {
            title = string.format("%s → %s", ev.source, ev.target),
            origin = origin,
            action = action,
            multiple = session.cfg.edge_action
                and session.cfg.edge_action.multiple,
            fallback_path = src_meta.path,
            cwd = session.root,
        }
        if not session.keep_open then
            cleanup_session(session)
        end
        -- After the float (if any) closes, so pickers get focus.
        vim.schedule(function()
            refs_mod.present(refs, opts)
        end)
    elseif ev.event == "path_action" then
        local items, title = refs_mod.path_items(session, ev)
        local opts = {
            title = title,
            origin = session.win_handle.origin_win,
            open = not (
                session.cfg.path_quickfix
                and session.cfg.path_quickfix.open == false
            ),
        }
        if not session.keep_open then
            cleanup_session(session)
        end
        vim.schedule(function()
            refs_mod.present_path(items, opts)
        end)
    elseif ev.event == "layout" then
        if not session.demo then
            layout_mod.save(
                session.root,
                session.provider,
                session.cfg,
                session.last_graph,
                ev
            )
        end
    elseif ev.event == "save_config" then
        local scope = ev.scope == "global" and "global" or "project"
        local extra = nil
        if session.provider then
            local p_name = session.provider.name
            extra = { provider = p_name }
            if session.cfg[p_name] ~= nil then
                extra[p_name] = session.cfg[p_name]
            end
        end
        local payload = ev.config or {}
        -- The drawer cannot edit the theme; the engine's copy is the
        -- colorscheme-resolved palette, which would freeze colors (and
        -- defeat `sync_colorscheme`) if persisted. Keep the file's own theme.
        payload.theme = nil
        local saved, err =
            project_config.save(scope, session.root, payload, extra)
        if saved then
            vim.notify("graph.nvim: saved " .. saved, vim.log.levels.INFO)
        else
            vim.notify(
                "graph.nvim: save failed: " .. tostring(err),
                vim.log.levels.ERROR
            )
        end
    elseif ev.event == "switch_provider" then
        if type(ev.provider) ~= "string" or ev.provider == "" then
            return
        end
        local ok, next_prov =
            pcall(providers.resolve, ev.provider, session.root)
        if not ok or not next_prov then
            return
        end
        session.provider = next_prov
        session.demo = false
        session.restore_layout = true
        session.last_graph = nil
        session.scan_cache = scanner.new_cache()
        session.dirty_paths = {}
        local engine_cfg =
            build_engine_config(session.cfg, next_prov, session.win_handle)
        M.send({ cmd = "update_config", config = engine_cfg })
        M.refresh({ fit = true })
    elseif ev.event == "provider_option" then
        if not session.provider or type(ev.key) ~= "string" then
            return
        end
        local pname = session.provider.name
        session.cfg[pname] = session.cfg[pname] or {}
        session.cfg[pname][ev.key] = ev.value
        session.last_graph = nil
        session.scan_cache = scanner.new_cache()
        session.dirty_paths = {}
        local opts = session.provider.get_options
                and session.provider.get_options(session.cfg)
            or {}
        M.send({
            cmd = "update_config",
            config = {
                provider = {
                    active = pname,
                    available = providers.list(),
                    options = opts,
                },
            },
        })
        M.refresh({ fit = false })
    elseif ev.event == "quit" then
        cleanup_session(session)
    end
end

--- Reads newly appended NDJSON lines from `session.paths.events`.
---@param session GraphSession
local function drain_events(session)
    if session.stopped then
        return
    end
    local path = session.paths.events
    local stat = uv.fs_stat(path)
    if not stat then
        return
    end
    if stat.size < session.events_offset then
        session.events_offset = 0
        session.events_pending = ""
    end
    if stat.size <= session.events_offset then
        return
    end

    local fd = uv.fs_open(path, "r", 420)
    if not fd then
        return
    end
    local chunk = uv.fs_read(
        fd,
        stat.size - session.events_offset,
        session.events_offset
    )
    uv.fs_close(fd)
    if type(chunk) ~= "string" or chunk == "" then
        return
    end

    session.events_offset = session.events_offset + #chunk
    session.events_pending = session.events_pending .. chunk

    while true do
        local nl = session.events_pending:find("\n", 1, true)
        if not nl then
            break
        end
        local line = vim.trim(session.events_pending:sub(1, nl - 1))
        session.events_pending = session.events_pending:sub(nl + 1)
        if line ~= "" then
            local ok, ev = pcall(vim.json.decode, line)
            if ok and type(ev) == "table" then
                handle_engine_event(session, ev)
            end
        end
    end
end

--- Starts watching `events.ndjson` for outbound engine events.
---@param session GraphSession
local function start_event_watcher(session)
    local watcher = uv.new_fs_event()
    if watcher then
        local ok = pcall(function()
            watcher:start(session.paths.events, {}, function(err)
                if not err then
                    vim.schedule(function()
                        drain_events(session)
                    end)
                end
            end)
        end)
        if ok then
            session.fs_watcher = watcher
        else
            close_uv(watcher)
        end
    end

    local timer = uv.new_timer()
    if timer then
        timer:start(50, 50, vim.schedule_wrap(function()
            drain_events(session)
        end))
        session.poll_timer = timer
    end
end

--- Sends an `EngineCommand` table to the active session's command stream.
---@param cmd_tbl table
---@return boolean
function M.send(cmd_tbl)
    local session = active_session
    if not session or session.stopped or not session.paths.commands then
        return false
    end
    local ok, encoded = pcall(vim.json.encode, cmd_tbl)
    if not ok or type(encoded) ~= "string" then
        return false
    end
    append_line(session.paths.commands, encoded)
    return true
end

--- Resolves a file path (absolute or relative to cwd) to the session's node
--- ID, passing anything else (an existing node ID) through.
---@param session GraphSession
---@param value string|nil
---@return string|nil
local function resolve_node(session, value)
    if type(value) ~= "string" or value == "" then
        return nil
    end
    local abs = vim.fn.fnamemodify(value, ":p")
    if not uv.fs_stat(abs) then
        return value
    end
    local rel = to_rel_id(session, abs)
    if rel then
        return rel
    end
    -- Buffer names may resolve through symlinks the root doesn't (macOS
    -- `/var` -> `/private/var`), so compare real paths too.
    local real, real_root = uv.fs_realpath(abs), session.root
        and uv.fs_realpath(session.root)
    if real and real_root then
        rel = to_rel_id({ root = real_root, provider = session.provider }, real)
    end
    return rel or value
end

--- Returns the file being edited: the current buffer, or the graph's origin
--- window when a special buffer (such as the graph itself) is focused.
---@param session GraphSession|nil
---@return string
local function current_file(session)
    local buf = vim.api.nvim_get_current_buf()
    local origin = session
        and session.win_handle
        and session.win_handle.origin_win
    if
        vim.bo[buf].buftype ~= ""
        and origin
        and vim.api.nvim_win_is_valid(origin)
    then
        buf = vim.api.nvim_win_get_buf(origin)
    end
    return vim.api.nvim_buf_get_name(buf)
end

---@class GraphShowPathOpts
---@field from? string Anchor file path or node ID (default: the current
---buffer, or the sidebar's origin window when the graph is focused).
---@field fit? boolean Fit the view to the path (default `true`).

--- Shows the shortest path from `opts.from` to `to` (file paths or node
--- IDs) in the active graph; `to = nil` clears it.
---@param to string|nil
---@param opts? GraphShowPathOpts
---@return boolean sent
function M.show_path(to, opts)
    opts = opts or {}
    local session = active_session
    if not session or session.stopped then
        vim.notify("graph.nvim: no graph is open", vim.log.levels.WARN)
        return false
    end
    if to == nil or to == "" then
        return M.send({ cmd = "show_path" })
    end
    local from_id = resolve_node(session, opts.from or current_file(session))
    if not from_id then
        vim.notify(
            "graph.nvim: no path start (open a file or pass `from`)",
            vim.log.levels.WARN
        )
        return false
    end
    return M.send({
        cmd = "show_path",
        from = from_id,
        to = resolve_node(session, to),
        fit = opts.fit ~= false,
    })
end

--- Shows how the nearest git-changed file reaches `to` (a file path or node
--- ID, default the current file), opening a graph sidebar if none is open.
---@param to string|nil
---@param opts? { fit?: boolean } `fit` the view to the path (default `true`).
---@return boolean sent
function M.show_impact(to, opts)
    opts = opts or {}
    if to == nil or to == "" then
        to = current_file(active_session)
    end
    if to ~= "" and uv.fs_stat(vim.fn.fnamemodify(to, ":p")) then
        -- Opening the graph can change the current directory's meaning.
        to = vim.fn.fnamemodify(to, ":p")
    end
    if
        not M.is_open() and not M.start({ mode = "vsplit", keep_open = true })
    then
        return false
    end
    return M.send({
        cmd = "show_path",
        changes = true,
        to = resolve_node(active_session, to),
        fit = opts.fit ~= false,
    })
end

--- Sends current diagnostic counts for `session.last_graph` to the engine
--- (when `live.diagnostics` is on and a command channel exists).
---@param session GraphSession
local function push_diagnostics(session)
    if
        session.stopped
        or not session.paths.commands
        or not session.last_graph
        or session.cfg.live.diagnostics == false
    then
        return
    end
    local counts = diagnostics.counts(session.last_graph)
    M.send({
        cmd = "set_diagnostics",
        -- An empty Lua table would encode as a JSON array.
        counts = next(counts) and counts or vim.empty_dict(),
    })
end

--- Sends current git working-tree statuses for `session.last_graph` to the
--- engine (when `live.git_status` is on and a command channel exists).
---@param session GraphSession
local function push_git_status(session)
    if
        session.stopped
        or session.demo
        or not session.root
        or not session.paths.commands
        or not session.last_graph
        or session.cfg.live.git_status == false
    then
        return
    end
    local root = session.root
    git_mod.status_async(root, function(by_rel)
        if session.stopped or not session.last_graph then
            return
        end
        local statuses = git_mod.node_statuses(
            root,
            session.last_graph,
            by_rel
        )
        M.send({
            cmd = "set_git_status",
            -- An empty Lua table would encode as a JSON array.
            statuses = next(statuses) and statuses or vim.empty_dict(),
        })
    end)
end

--- Re-scans the workspace using the active provider and pushes incremental
--- diffs or `replace_graph`.
---@param opts? table Optional `{ fit, sync, dirty_paths, active_path }`.
---@return boolean
function M.refresh(opts)
    opts = opts or {}
    local session = active_session
    if
        not session
        or session.stopped
        or session.demo
        or not session.provider
    then
        return false
    end

    local active_path = opts.active_path
    if active_path == nil then
        active_path = vim.api.nvim_buf_get_name(0)
        if
            session.win_handle
            and vim.api.nvim_get_current_buf() == session.win_handle.buf
        then
            active_path = nil
        end
    end

    session.scan_gen = session.scan_gen + 1
    local gen = session.scan_gen
    local fit = opts.fit == true

    local function apply_scan(raw)
        if session.stopped or gen ~= session.scan_gen then
            return false
        end
        local next_graph = {
            nodes = raw.nodes or {},
            edges = raw.edges or {},
            initial_focus = raw.initial_focus,
        }
        local use_inc = session.cfg.live
            and session.cfg.live.incremental_updates ~= false
        if use_inc and session.last_graph ~= nil and not fit then
            local cmds = diff_mod.compute(session.last_graph, next_graph)
            for _, cmd_tbl in ipairs(cmds) do
                M.send(cmd_tbl)
            end
        else
            local nodes, temperature = next_graph.nodes, nil
            if session.restore_layout then
                session.restore_layout = false
                nodes, temperature = layout_mod.apply(
                    nodes,
                    layout_mod.load(session.root, session.provider, session.cfg)
                )
            end
            M.send({
                cmd = "replace_graph",
                nodes = nodes,
                edges = next_graph.edges,
                initial_focus = next_graph.initial_focus,
                temperature = temperature,
                fit = fit,
            })
        end
        session.last_graph = next_graph
        push_diagnostics(session)
        push_git_status(session)
        return true
    end

    local use_async = opts.sync ~= true
        and session.cfg.live
        and session.cfg.live.async_scan ~= false
    if not use_async then
        local raw = session.provider.scan({
            root = session.root,
            active_path = active_path,
            config = session.cfg,
            anchor = session.anchor,
        })
        return apply_scan(raw)
    end

    scanner.scan_async(
        session.provider,
        {
            root = session.root,
            active_path = active_path,
            config = session.cfg,
            anchor = session.anchor,
        },
        session.scan_cache,
        {
            dirty_paths = opts.dirty_paths,
            is_cancelled = function()
                return session.stopped or gen ~= session.scan_gen
            end,
        },
        function(raw)
            apply_scan(raw)
        end
    )
    return true
end

--- Attaches Neovim autocmds for live buffer focus and save rescans to
--- `session`.
---@param session GraphSession
local function attach_live_autocmds(session)
    local group = vim.api.nvim_create_augroup(
        "GraphNvimLive_" .. session.id,
        { clear = true }
    )
    session.augroup = group

    if session.cfg.live.follow_buffer and not session.demo then
        vim.api.nvim_create_autocmd("BufEnter", {
            group = group,
            callback = function(args)
                if session.stopped then
                    return
                end
                if
                    args.buf == session.win_handle.buf
                    or vim.bo[args.buf].buftype ~= ""
                then
                    return
                end
                local name = vim.api.nvim_buf_get_name(args.buf)
                local rel = to_rel_id(session, name)
                if rel then
                    M.send({
                        cmd = "set_active",
                        id = rel,
                        center = session.cfg.live.center_on_buf_enter,
                    })
                end
            end,
        })
    end

    if session.cfg.live.rescan_on_save and not session.demo then
        vim.api.nvim_create_autocmd("BufWritePost", {
            group = group,
            callback = function(args)
                if session.stopped or args.buf == session.win_handle.buf then
                    return
                end
                local name = vim.api.nvim_buf_get_name(args.buf)
                local rel = to_rel_id(session, name)
                if not rel then
                    return
                end
                session.dirty_paths[rel] = true
                close_uv(session.save_timer)
                local timer = uv.new_timer()
                if not timer then
                    return
                end
                session.save_timer = timer
                local delay = math.max(50, session.cfg.live.debounce_ms or 250)
                timer:start(delay, 0, vim.schedule_wrap(function()
                    close_uv(session.save_timer)
                    session.save_timer = nil
                    local dirty = session.dirty_paths
                    session.dirty_paths = {}
                    M.refresh({ dirty_paths = dirty })
                end))
            end,
        })
    end
end

--- Re-sends the resolved theme on `ColorScheme` for any session with a live
--- command channel (float or sidebar). Deferred with `vim.schedule` so it runs
--- after other `ColorScheme` handlers (e.g. transparency plugins) finish.
---@param session GraphSession
local function attach_theme_autocmds(session)
    local group = vim.api.nvim_create_augroup(
        "GraphNvimTheme_" .. session.id,
        { clear = true }
    )
    session.theme_augroup = group
    vim.api.nvim_create_autocmd("ColorScheme", {
        group = group,
        callback = function()
            vim.schedule(function()
                if session.stopped then
                    return
                end
                M.send({
                    cmd = "update_config",
                    config = {
                        theme = theme_mod.resolve(
                            session.cfg,
                            session.win_handle.win
                        ),
                    },
                })
            end)
        end,
    })
end

--- Re-sends diagnostic counts when diagnostics change, coalescing bursts
--- (servers often publish many files at once) into one update.
---@param session GraphSession
local function attach_diagnostic_autocmds(session)
    local group = vim.api.nvim_create_augroup(
        "GraphNvimDiagnostics_" .. session.id,
        { clear = true }
    )
    session.diag_augroup = group
    local pending = false
    vim.api.nvim_create_autocmd("DiagnosticChanged", {
        group = group,
        callback = function()
            if pending or session.stopped then
                return
            end
            pending = true
            vim.defer_fn(function()
                pending = false
                push_diagnostics(session)
            end, DIAGNOSTIC_DEBOUNCE_MS)
        end,
    })
end

--- Re-sends git working-tree status on buffer writes and terminal focus
--- changes, coalescing bursts into a single `git status` run.
---@param session GraphSession
local function attach_git_autocmds(session)
    local group = vim.api.nvim_create_augroup(
        "GraphNvimGit_" .. session.id,
        { clear = true }
    )
    session.git_augroup = group
    local pending = false
    vim.api.nvim_create_autocmd({ "BufWritePost", "FocusGained" }, {
        group = group,
        callback = function()
            if pending or session.stopped then
                return
            end
            pending = true
            vim.defer_fn(function()
                pending = false
                push_git_status(session)
            end, GIT_DEBOUNCE_MS)
        end,
    })
end

--- Scopes `vim.o.mousemoveevent = true` to when `session.win_handle.win` has
--- focus so Neovim emits `\x1b[?1003h` hover motion to the terminal PTY
--- without disrupting multi-key mappings in normal editing windows.
---@param session GraphSession
local function attach_hover_autocmds(session)
    local group = vim.api.nvim_create_augroup(
        "GraphNvimHover_" .. session.id,
        { clear = true }
    )
    session.hover_augroup = group

    vim.api.nvim_create_autocmd("WinEnter", {
        group = group,
        callback = function()
            if session.stopped then
                return
            end
            if vim.api.nvim_get_current_win() == session.win_handle.win then
                vim.o.mousemoveevent = true
            end
        end,
    })

    vim.api.nvim_create_autocmd("WinLeave", {
        group = group,
        callback = function()
            if
                vim.api.nvim_get_current_win() == session.win_handle.win
                and session.prev_mousemoveevent ~= nil
            then
                vim.o.mousemoveevent = session.prev_mousemoveevent
            end
        end,
    })
end

--- Starts a new `graph-engine` terminal session, replacing any existing one.
---@param opts? table
---@return GraphSession|nil
function M.start(opts)
    opts = opts or {}
    if active_session then
        M.stop()
    end

    local base_cfg = config_mod.get()
    local demo = opts.demo == true
    local active_path = vim.api.nvim_buf_get_name(0)
    -- Where the graph was opened from (LSP call hierarchy roots here).
    local anchor = {
        buf = vim.api.nvim_get_current_buf(),
        cursor = vim.api.nvim_win_get_cursor(0),
    }
    local root = opts.root
    if not demo and not root then
        local prov_name = opts.provider or base_cfg.provider
        if not prov_name or prov_name == "" or prov_name == "auto" then
            for _, name in ipairs(providers.list()) do
                if name ~= "project" then
                    local prov = providers.get(name)
                    if prov and prov.find_root and prov.detect then
                        local cand = prov.find_root(active_path)
                        if cand and prov.detect(cand) then
                            root = cand
                            break
                        end
                    end
                end
            end
        else
            local provisional = providers.resolve(prov_name, nil)
            if provisional.find_root then
                root = provisional.find_root(active_path)
            end
        end
        if not root then
            local fallback = providers.get("project")
            root = (
                fallback
                and fallback.find_root
                and fallback.find_root(active_path)
            ) or vim.fn.getcwd()
        end
    end

    local proj_overlay = project_config.load(root, opts.preset)
    local cfg = config_mod.merge(proj_overlay)
    if opts.config then
        cfg = vim.tbl_deep_extend("force", cfg, opts.config)
    end

    local bin_path, bin_err = binary.find(cfg)
    if not bin_path then
        vim.notify("graph.nvim: " .. bin_err, vim.log.levels.ERROR)
        return nil
    end

    local mode = opts.mode or cfg.window.mode or "float"
    local keep_open = opts.keep_open
    if keep_open == nil then
        keep_open = mode ~= "float"
    end
    local live_enabled = cfg.live and cfg.live.enabled
    local use_commands = live_enabled == true
    local use_live = use_commands and keep_open

    local async_boot = not demo
        and use_commands
        and cfg.live.async_scan ~= false
        and opts.sync ~= true
    local provider, graph_input
    if not demo then
        local prov_name = opts.provider or cfg.provider
        provider = providers.resolve(prov_name, root)
        if provider.defaults_for_root then
            local auto_defaults = provider.defaults_for_root(root, cfg)
            if type(auto_defaults) == "table" then
                cfg = vim.tbl_deep_extend("force", cfg, auto_defaults)
                cfg = vim.tbl_deep_extend("force", cfg, proj_overlay)
                if opts.config then
                    cfg = vim.tbl_deep_extend("force", cfg, opts.config)
                end
            end
        end
        if async_boot then
            graph_input = { nodes = {}, edges = {} }
        else
            graph_input = provider.scan({
                root = root,
                active_path = active_path,
                config = cfg,
                anchor = anchor,
            })
        end
    end

    local enable_hover = cfg.window.enable_mouse_hover ~= false
    local prev_mousemove = nil
    if enable_hover then
        prev_mousemove = vim.o.mousemoveevent
    end
    local win_handle = window_mod.open(cfg.window, mode, opts.win)
    local base_tmp = vim.fn.tempname()
    local paths = {
        config = base_tmp .. ".cfg.json",
        events = base_tmp .. ".events.ndjson",
    }
    write_text(paths.events, "")

    local engine_cfg = build_engine_config(cfg, provider, win_handle)
    write_text(paths.config, vim.json.encode(engine_cfg))

    local cmd = {
        bin_path,
        "--config",
        paths.config,
        "--output",
        paths.events,
    }
    if demo then
        table.insert(cmd, "--demo")
    else
        paths.input = base_tmp .. ".input.json"
        local nodes, temperature = layout_mod.apply(
            graph_input.nodes or {},
            layout_mod.load(root, provider, cfg)
        )
        write_text(
            paths.input,
            vim.json.encode({
                nodes = nodes,
                edges = graph_input.edges or {},
                initial_focus = graph_input.initial_focus,
                temperature = temperature,
            })
        )
        table.insert(cmd, "--input")
        table.insert(cmd, paths.input)
    end

    if keep_open then
        table.insert(cmd, "--keep-open")
    end
    if use_commands then
        paths.commands = base_tmp .. ".cmd.ndjson"
        write_text(paths.commands, "")
        table.insert(cmd, "--commands")
        table.insert(cmd, paths.commands)
    end

    session_seq = session_seq + 1
    ---@type GraphSession
    local session = {
        id = session_seq,
        cfg = cfg,
        provider = provider,
        root = root,
        anchor = anchor,
        win_handle = win_handle,
        job_id = nil,
        keep_open = keep_open,
        demo = demo,
        paths = paths,
        events_offset = 0,
        events_pending = "",
        fs_watcher = nil,
        poll_timer = nil,
        save_timer = nil,
        augroup = nil,
        hover_augroup = nil,
        prev_mousemoveevent = prev_mousemove,
        scan_cache = scanner.new_cache(),
        scan_gen = 0,
        last_graph = (not async_boot and graph_input) or nil,
        dirty_paths = {},
        restore_layout = async_boot,
        stopped = false,
    }
    active_session = session

    local job_id = window_mod.start_terminal(cmd, {
        on_exit = function()
            vim.schedule(function()
                drain_events(session)
                cleanup_session(session)
            end)
        end,
    })

    if not job_id or job_id <= 0 then
        cleanup_session(session)
        vim.notify(
            "graph.nvim: failed to start graph-engine terminal",
            vim.log.levels.ERROR
        )
        return nil
    end

    session.job_id = job_id
    start_event_watcher(session)
    if async_boot then
        M.refresh({ fit = true, active_path = active_path })
    end
    if use_live then
        attach_live_autocmds(session)
    end
    if use_commands and cfg.live.sync_colorscheme then
        attach_theme_autocmds(session)
    end
    if use_commands and cfg.live.diagnostics ~= false then
        attach_diagnostic_autocmds(session)
        push_diagnostics(session)
    end
    if use_commands and not demo and cfg.live.git_status ~= false then
        attach_git_autocmds(session)
        push_git_status(session)
    end
    if enable_hover then
        attach_hover_autocmds(session)
    end

    if vim.api.nvim_win_is_valid(win_handle.win) then
        vim.api.nvim_set_current_win(win_handle.win)
        if enable_hover then
            vim.o.mousemoveevent = true
        end
        pcall(vim.cmd, "startinsert")
    end

    return session
end

--- Returns `true` if `buf` is a terminal running `graph-engine` that graph.nvim
--- does not own, e.g. one recreated by `:mksession` / session restore. Neovim
--- names terminals `term://{cwd}//{pid}:{cmd}`, keeping only the executable,
--- so such a terminal relaunches a bare engine showing the demo graph.
---@param buf integer
---@return boolean
local function is_orphan_engine_buf(buf)
    if active_session and active_session.win_handle.buf == buf then
        return false
    end
    if
        not vim.api.nvim_buf_is_valid(buf)
        or vim.bo[buf].buftype ~= "terminal"
    then
        return false
    end
    local cmd = vim.api.nvim_buf_get_name(buf):match("^term://.-//%d+:(.*)$")
    if not cmd then
        return false
    end
    local exe = vim.fn.fnamemodify(vim.trim(cmd):match("^%S+") or "", ":t")
    if exe == "graph-engine" or exe == "graph-engine.exe" then
        return true
    end
    local bin = binary.find(config_mod.get())
    return bin ~= nil and exe == vim.fn.fnamemodify(bin, ":t")
end

--- Wipes every orphaned `graph-engine` terminal buffer, stopping its job.
local function delete_orphan_bufs()
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        if is_orphan_engine_buf(buf) then
            pcall(vim.api.nvim_buf_delete, buf, { force = true })
        end
    end
end

--- Replaces orphaned `graph-engine` terminals (see `is_orphan_engine_buf`)
--- with a real live session in the first such split, keeping the restored
--- layout and focus. Extra orphans are closed. When a session is already
--- active, orphans are only closed.
function M.restore_orphans()
    local target
    for _, win in ipairs(vim.api.nvim_list_wins()) do
        local buf = vim.api.nvim_win_get_buf(win)
        if is_orphan_engine_buf(buf) then
            local floating = vim.api.nvim_win_get_config(win).relative ~= ""
            if not target and not floating and not M.is_open() then
                target = win
            elseif #vim.api.nvim_list_wins() > 1 then
                pcall(vim.api.nvim_win_close, win, true)
            end
        end
    end

    if target then
        local prev_win = vim.api.nvim_get_current_win()
        local origin = nil
        local tab = vim.api.nvim_win_get_tabpage(target)
        for _, win in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
            local buf = vim.api.nvim_win_get_buf(win)
            if
                win ~= target
                and vim.api.nvim_win_get_config(win).relative == ""
                and vim.bo[buf].buftype == ""
            then
                origin = win
                break
            end
        end
        if origin then
            vim.api.nvim_set_current_win(origin)
        end
        local mode = vim.fn.winwidth(target) < vim.o.columns and "vsplit"
            or "split"
        M.start({ mode = mode, keep_open = true, win = target })
        delete_orphan_bufs()
        if prev_win ~= target and vim.api.nvim_win_is_valid(prev_win) then
            vim.api.nvim_set_current_win(prev_win)
            pcall(vim.cmd.stopinsert)
        end
    else
        delete_orphan_bufs()
    end
end

--- Returns `true` if a graph session is currently open.
---@return boolean
function M.is_open()
    return active_session ~= nil and not active_session.stopped
end

--- Stops and cleans up the active graph session, if any.
function M.stop()
    cleanup_session(active_session)
end

-- Exposed for tests.
M._handle_engine_event = handle_engine_event

--- Replaces the active session (tests only).
---@param session GraphSession|nil
function M._set_active(session)
    active_session = session
end

return M

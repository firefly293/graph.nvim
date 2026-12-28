--- Obsidian vault graph provider with wikilinks, tags, attachments, and
--- automatic `.obsidian/graph.json` import.

local M = {
    name = "obsidian",
}

local uv = vim.uv or vim.loop

local NOTE_EXTS = {
    md = true,
    markdown = true,
}

local DEFAULT_IGNORE = {
    [".git"] = true,
    [".obsidian"] = true,
    [".trash"] = true,
    node_modules = true,
}

--- Normalizes `/` separators and resolves `.` / `..` in relative paths.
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

--- Normalizes an absolute filesystem path without trailing slashes.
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

--- Returns parent directory of `rel_path`, or `""` at root.
---@param rel_path string
---@return string
local function dirname(rel_path)
    return rel_path:match("^(.+)/[^/]+$") or ""
end

--- Joins a base dir and relative child cleanly.
---@param base_dir string
---@param child string
---@return string
local function join_rel(base_dir, child)
    if base_dir == "" then
        return normalize_path(child)
    end
    return normalize_path(base_dir .. "/" .. child)
end

--- Returns lowercase extension and stem for `rel_path`.
---@param rel_path string
---@return string ext, string stem
local function split_ext_stem(rel_path)
    local base = basename(rel_path)
    local stem, ext = base:match("^(.+)%.([^%.]+)$")
    if stem and ext then
        return ext:lower(), stem
    end
    return "", base
end

--- Reads up to `limit` bytes from `abs_path`, returning nil on error.
---@param abs_path string
---@param limit? integer
---@return string|nil
local function read_file(abs_path, limit)
    local fd = uv.fs_open(abs_path, "r", 438)
    if not fd then
        return nil
    end
    local stat = uv.fs_fstat(fd)
    local size = stat and stat.size or 0
    if limit and size > limit then
        size = limit
    end
    local data = size > 0 and uv.fs_read(fd, size, 0) or ""
    uv.fs_close(fd)
    return data
end

--- Returns true when `abs_dir/.obsidian` exists as a directory.
---@param root string
---@return boolean
function M.detect(root)
    if type(root) ~= "string" or root == "" then
        return false
    end
    local st = uv.fs_stat(norm_abs(root) .. "/.obsidian")
    return st ~= nil and st.type == "directory"
end

--- Walks upward from `start_path` looking for an `.obsidian` directory.
---@param start_path string|nil
---@return string
function M.find_root(start_path)
    local cur = start_path
    if not cur or cur == "" then
        cur = vim.fn.getcwd()
    end
    cur = vim.fn.fnamemodify(cur, ":p")
    local st = uv.fs_stat(cur)
    if st and st.type == "file" then
        cur = vim.fn.fnamemodify(cur, ":h")
    end
    cur = norm_abs(cur)

    local dir = cur
    while dir and dir ~= "" do
        if M.detect(dir) then
            return dir
        end
        local parent = vim.fn.fnamemodify(dir, ":h")
        if parent == dir then
            break
        end
        dir = norm_abs(parent)
    end
    return require("graph.providers.project").find_root(start_path)
end

--- Returns a boolean flag defaulting to `fallback` when nil.
---@param tbl table
---@param key string
---@param fallback boolean
---@return boolean
local function bool_opt(tbl, key, fallback)
    if tbl[key] == nil then
        return fallback
    end
    return tbl[key] == true
end

--- Exposes runtime-toggleable Obsidian options for the in-TUI drawer.
---@param cfg GraphConfig|nil
---@return table[]
function M.get_options(cfg)
    local obs = (cfg and cfg.obsidian) or {}
    return {
        {
            key = "include_attachments",
            label = "Attachments",
            type = "bool",
            value = bool_opt(obs, "include_attachments", true),
        },
        {
            key = "include_tags",
            label = "Tag nodes",
            type = "bool",
            value = bool_opt(obs, "include_tags", true),
        },
        {
            key = "include_unresolved",
            label = "Unresolved notes",
            type = "bool",
            value = bool_opt(obs, "include_unresolved", true),
        },
    }
end

--- Converts Obsidian 24-bit integer RGB into `#RRGGBB`.
---@param rgb integer
---@return string|nil
local function rgb_to_hex(rgb)
    if type(rgb) ~= "number" then
        return nil
    end
    local n = math.max(0, math.min(0xffffff, math.floor(rgb)))
    return string.format("#%06x", n)
end

--- Imports `.obsidian/graph.json` into partial `graph.nvim` config defaults.
---@param root string
---@param cfg? GraphConfig
---@return table|nil
function M.defaults_for_root(root, cfg)
    if
        cfg
        and cfg.obsidian
        and cfg.obsidian.import_obsidian_config == false
    then
        return nil
    end
    local raw_text = read_file(norm_abs(root) .. "/.obsidian/graph.json")
    if not raw_text or raw_text == "" then
        return nil
    end
    local ok, data = pcall(vim.json.decode, raw_text)
    if not ok or type(data) ~= "table" then
        return nil
    end

    local obs = {}
    if type(data.showAttachments) == "boolean" then
        obs.include_attachments = data.showAttachments
    end
    if type(data.showTags) == "boolean" then
        obs.include_tags = data.showTags
    end
    if type(data.hideUnresolved) == "boolean" then
        obs.include_unresolved = not data.hideUnresolved
    end

    local filters = {}
    if type(data.showOrphans) == "boolean" then
        filters.show_orphans = data.showOrphans
    end
    if type(data.search) == "string" then
        filters.query = data.search
    end

    local groups = {}
    if type(data.colorGroups) == "table" then
        for _, item in ipairs(data.colorGroups) do
            if
                type(item) == "table"
                and type(item.query) == "string"
                and item.query ~= ""
                and type(item.color) == "table"
            then
                local hex = rgb_to_hex(item.color.rgb)
                if hex then
                    table.insert(groups, {
                        query = item.query,
                        color = hex,
                    })
                end
            end
        end
    end

    local engine = {}
    if next(filters) ~= nil then
        engine.filters = filters
    end
    if #groups > 0 then
        engine.groups = groups
    end

    local out = {}
    if next(obs) ~= nil then
        out.obsidian = obs
    end
    if next(engine) ~= nil then
        out.engine = engine
    end
    return next(out) ~= nil and out or nil
end

--- Recursively collects vault files under `root`.
---@param root string
---@param ignore_map table<string, boolean>
---@return string[]
local function walk_vault(root, ignore_map)
    local out = {}
    local function walk(abs_dir, rel_dir)
        local handle = uv.fs_scandir(abs_dir)
        if not handle then
            return
        end
        while true do
            local name, kind = uv.fs_scandir_next(handle)
            if not name then
                break
            end
            if not ignore_map[name] then
                local child_rel = rel_dir == ""
                    and name
                    or (rel_dir .. "/" .. name)
                local child_abs = abs_dir .. "/" .. name
                local entry_kind = kind
                if not entry_kind then
                    local st = uv.fs_stat(child_abs)
                    entry_kind = st and st.type or nil
                end
                if entry_kind == "directory" then
                    walk(child_abs, child_rel)
                elseif entry_kind == "file" then
                    table.insert(out, normalize_path(child_rel))
                end
            end
        end
    end
    walk(root, "")
    table.sort(out)
    return out
end

--- Trims surrounding whitespace and matching quotes from a scalar token.
---@param value string
---@return string
local function unquote(value)
    local trimmed = value:match("^%s*(.-)%s*$")
    if
        (trimmed:sub(1, 1) == "\"" and trimmed:sub(-1) == "\"")
        or (trimmed:sub(1, 1) == "'" and trimmed:sub(-1) == "'")
    then
        return trimmed:sub(2, -2)
    end
    return trimmed
end

--- Parses a YAML inline `[a, b]` or multiline `- item` list under `key`.
---@param fm string
---@param key string
---@return string[]
local function parse_yaml_list(fm, key)
    local items = {}
    local lines = {}
    for line in fm:gmatch("[^\r\n]+") do
        table.insert(lines, line)
    end
    local pat = "^" .. key .. "%s*:%s*(.*)$"
    for i, line in ipairs(lines) do
        local rest = line:match(pat)
        if rest then
            local inline = rest:match("^%[(.*)%]$")
            if inline then
                for tok in inline:gmatch("[^,]+") do
                    local clean = unquote(tok)
                    if clean ~= "" then
                        table.insert(items, clean)
                    end
                end
            elseif rest:match("^%s*$") then
                for j = i + 1, #lines do
                    local sub = lines[j]
                    local item = sub:match("^%s+%-%s+(.+)$")
                    if item then
                        local clean = unquote(item)
                        if clean ~= "" then
                            table.insert(items, clean)
                        end
                    elseif sub:match("^%S") then
                        break
                    end
                end
            else
                local clean = unquote(rest)
                if clean ~= "" then
                    table.insert(items, clean)
                end
            end
            break
        end
    end
    return items
end

--- Splits YAML frontmatter and body, removing fenced/inline code from body.
---@param text string
---@return string[], string[], string
local function parse_frontmatter_and_body(text)
    local tags = {}
    local aliases = {}
    local body = text
    local fm, rest = text:match("^%-%-%-\r?\n(.-)\r?\n%-%-%-\r?\n?(.*)$")
    if fm then
        for _, t in ipairs(parse_yaml_list(fm, "tags")) do
            local clean = t:gsub("^#", ""):lower()
            if clean ~= "" then
                table.insert(tags, clean)
            end
        end
        for _, t in ipairs(parse_yaml_list(fm, "tag")) do
            local clean = t:gsub("^#", ""):lower()
            if clean ~= "" then
                table.insert(tags, clean)
            end
        end
        for _, a in ipairs(parse_yaml_list(fm, "aliases")) do
            table.insert(aliases, a)
        end
        for _, a in ipairs(parse_yaml_list(fm, "alias")) do
            table.insert(aliases, a)
        end
        body = rest or ""
    end

    -- Strip fenced and inline code blocks before extracting links/tags.
    body = body:gsub("```.-```", "\n")
    body = body:gsub("`[^`\n]+`", " ")
    return tags, aliases, body
end

--- Extracts Obsidian `#tags`, `[[wikilinks]]`, `![[embeds]]`, and `[](rel)`.
---@param body string
---@param seed_tags string[]
---@return string[] tags, table[] wikis, string[] mds
local function extract_note_refs(body, seed_tags)
    local tags = {}
    local tag_seen = {}
    for _, t in ipairs(seed_tags) do
        if not tag_seen[t] then
            tag_seen[t] = true
            table.insert(tags, t)
        end
    end

    for prefix, tag in body:gmatch("([%s(])#([A-Za-z_][%w_%-%/]*)") do
        local _ = prefix
        local low = tag:lower()
        if not tag_seen[low] then
            tag_seen[low] = true
            table.insert(tags, low)
        end
    end
    local lead_tag = body:match("^#([A-Za-z_][%w_%-%/]*)")
    if lead_tag then
        local low = lead_tag:lower()
        if not tag_seen[low] then
            tag_seen[low] = true
            table.insert(tags, low)
        end
    end

    local wikis = {}
    local pos = 1
    while pos <= #body do
        local s, e, bang, inner = body:find("(!?)%[%[([^%]]+)%]%]", pos)
        if not s then
            break
        end
        local raw = inner:match("^([^|]+)") or inner
        raw = raw:match("^([^#]+)") or raw
        raw = raw:match("^%s*(.-)%s*$")
        if raw ~= "" then
            table.insert(wikis, { target = raw, embed = (bang == "!") })
        end
        pos = e + 1
    end

    local mds = {}
    for target in body:gmatch("%[[^%]]*%]%(([^)%s]+)%)") do
        if
            not target:match("^https?://")
            and not target:match("^mailto:")
            and target:sub(1, 1) ~= "#"
        then
            local clean = (target:match("^([^#]+)") or target):gsub("%%20", " ")
            if clean ~= "" then
                table.insert(mds, clean)
            end
        end
    end

    return tags, wikis, mds
end

--- Registers a candidate key under shortest-path tie-breaking.
---@param map table<string, string>
---@param key string
---@param rel string
local function put_shortest(map, key, rel)
    local low = key:lower()
    local cur = map[low]
    if not cur or #rel < #cur or (#rel == #cur and rel < cur) then
        map[low] = rel
    end
end

--- Resolves a wikilink target against vault notes, aliases, and attachments.
---@param from_rel string
---@param raw_target string
---@param idx table
---@return string|nil rel, boolean is_attachment
local function resolve_wikilink(from_rel, raw_target, idx)
    local clean = normalize_path(raw_target)
    local rel_try = join_rel(dirname(from_rel), raw_target)
    local candidates = {
        clean,
        rel_try,
        clean .. ".md",
        rel_try .. ".md",
    }
    for _, cand in ipairs(candidates) do
        local low = cand:lower()
        if idx.notes_by_rel[low] then
            return idx.notes_by_rel[low], false
        end
        if idx.atts_by_rel[low] then
            return idx.atts_by_rel[low], true
        end
    end

    local key = clean:lower()
    if idx.notes_by_stem[key] then
        return idx.notes_by_stem[key], false
    end
    if idx.notes_by_alias[key] then
        return idx.notes_by_alias[key], false
    end
    if idx.atts_by_name[key] then
        return idx.atts_by_name[key], true
    end
    return nil, false
end

--- Scans the Obsidian vault and builds a `GraphInput` table.
---@param ctx { root?: string, active_path?: string, config?: GraphConfig }
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local scanner = require("graph.scanner")
    local yield = ctx.yield or function() end
    local cfg = ctx.config or require("graph.config").get()
    local obs_cfg = cfg.obsidian or {}
    local root = norm_abs(ctx.root or M.find_root(ctx.active_path))

    local include_att = bool_opt(obs_cfg, "include_attachments", true)
    local include_tags = bool_opt(obs_cfg, "include_tags", true)
    local include_unres = bool_opt(obs_cfg, "include_unresolved", true)
    local max_read = (cfg.project and cfg.project.max_read_bytes) or 65536

    local files = type(ctx.files) == "table"
        and ctx.files
        or walk_vault(root, DEFAULT_IGNORE)
    local file_cache = type(ctx.file_cache) == "table"
        and ctx.file_cache
        or nil
    local idx = {
        notes_by_rel = {},
        notes_by_stem = {},
        notes_by_alias = {},
        atts_by_rel = {},
        atts_by_name = {},
    }
    local parsed_notes = {}
    local att_files = {}

    for _, rel in ipairs(files) do
        yield()
        local ext, stem = split_ext_stem(rel)
        local abs_path = root .. "/" .. rel
        if NOTE_EXTS[ext] then
            idx.notes_by_rel[rel:lower()] = rel
            idx.notes_by_rel[(rel:gsub("%.[^%.]+$", "")):lower()] = rel
            put_shortest(idx.notes_by_stem, stem, rel)

            local text = file_cache and file_cache[abs_path] or nil
            if text == nil then
                text = read_file(abs_path, max_read) or ""
            end
            local refs = scanner.memo(ctx, rel, text, function()
                local fm_tags, found, body = parse_frontmatter_and_body(text)
                local tags, wikis, mds = extract_note_refs(body, fm_tags)
                return {
                    tags = tags,
                    aliases = found,
                    wikis = wikis,
                    mds = mds,
                }
            end)
            for _, alias in ipairs(refs.aliases) do
                put_shortest(idx.notes_by_alias, alias, rel)
            end
            table.insert(parsed_notes, {
                rel = rel,
                abs = abs_path,
                stem = stem,
                tags = refs.tags,
                aliases = refs.aliases,
                wikis = refs.wikis,
                mds = refs.mds,
            })
        else
            idx.atts_by_rel[rel:lower()] = rel
            put_shortest(idx.atts_by_name, basename(rel), rel)
            table.insert(att_files, {
                rel = rel,
                abs = abs_path,
                ext = ext,
                name = basename(rel),
            })
        end
    end

    -- Kept for `find_references`.
    M._last = { root = root, idx = idx }

    local project = require("graph.providers.project")
    local active_rel = project.to_relative(root, ctx.active_path)
    if active_rel and not idx.notes_by_rel[active_rel:lower()] then
        active_rel = nil
    end

    local nodes = {}
    local edges = {}
    local edge_seen = {}
    local tag_nodes = {}
    local unres_nodes = {}

    local function add_edge(src, dst, kind)
        if src == dst then
            return
        end
        local key = src .. "\0" .. dst .. "\0" .. kind
        if not edge_seen[key] then
            edge_seen[key] = true
            table.insert(edges, {
                source = src,
                target = dst,
                kind = kind,
                directed = true,
            })
        end
    end

    for _, note in ipairs(parsed_notes) do
        yield()
        local top = note.rel:match("^([^/]+)/")
        table.insert(nodes, {
            id = note.rel,
            label = note.stem,
            subtitle = note.rel,
            group = top or "vault",
            kind = "note",
            active = (note.rel == active_rel),
            tags = note.tags,
            metadata = {
                path = note.abs,
                node_kind = "note",
                aliases = note.aliases,
            },
        })

        for _, ref in ipairs(note.wikis) do
            local target, is_att = resolve_wikilink(note.rel, ref.target, idx)
            if target then
                if not is_att or include_att then
                    local kind = (ref.embed or is_att) and "embed"
                        or "wikilink"
                    add_edge(note.rel, target, kind)
                end
            elseif include_unres then
                local ukey = normalize_path(ref.target):lower()
                local uid = "unresolved:" .. ukey
                if not unres_nodes[uid] then
                    unres_nodes[uid] = true
                    local disp = ref.target
                    table.insert(nodes, {
                        id = uid,
                        label = disp,
                        subtitle = "unresolved note",
                        group = "unresolved",
                        kind = "unresolved",
                        tags = { "unresolved" },
                        metadata = {
                            node_kind = "unresolved",
                            target = disp,
                            vault_root = root,
                            folder = dirname(note.rel),
                        },
                    })
                end
                add_edge(note.rel, uid, "wikilink")
            end
        end

        for _, md_target in ipairs(note.mds) do
            local target, is_att = resolve_wikilink(note.rel, md_target, idx)
            if target and (not is_att or include_att) then
                add_edge(note.rel, target, is_att and "embed" or "wikilink")
            end
        end

        if include_tags then
            for _, tag in ipairs(note.tags) do
                local tid = "tag:" .. tag
                if not tag_nodes[tid] then
                    tag_nodes[tid] = true
                    table.insert(nodes, {
                        id = tid,
                        label = "#" .. tag,
                        subtitle = "tag",
                        group = "tag",
                        kind = "tag",
                        tags = { tag },
                        metadata = {
                            node_kind = "tag",
                            tag = tag,
                        },
                    })
                end
                add_edge(note.rel, tid, "tag")
            end
        end
    end

    if include_att then
        for _, att in ipairs(att_files) do
            table.insert(nodes, {
                id = att.rel,
                label = att.name,
                subtitle = att.rel,
                group = "attachment",
                kind = "attachment",
                tags = att.ext ~= "" and { att.ext, "attachment" }
                    or { "attachment" },
                metadata = {
                    path = att.abs,
                    node_kind = "attachment",
                },
            })
        end
    end

    table.sort(edges, function(a, b)
        if a.source ~= b.source then
            return a.source < b.source
        end
        return a.target < b.target
    end)

    return {
        nodes = nodes,
        edges = edges,
        initial_focus = active_rel,
    }
end

--- Handles interactive actions on tag hubs and unresolved Obsidian notes.
---@param ev table
---@param ctx table Action context (`session`, `send`, `refresh`, `close`).
---@return boolean
function M.on_action(ev, ctx)
    local meta = type(ev.metadata) == "table" and ev.metadata or {}
    local kind = meta.node_kind
    if not kind and type(ev.id) == "string" then
        if ev.id:sub(1, 4) == "tag:" then
            kind = "tag"
        elseif ev.id:sub(1, 11) == "unresolved:" then
            kind = "unresolved"
        end
    end

    if kind == "tag" then
        local tag = meta.tag or ev.id:sub(5)
        ctx.send({
            cmd = "update_config",
            config = {
                filters = { query = "tag:" .. tag },
            },
        })
        return true
    end

    if kind == "unresolved" then
        local target = meta.target or ev.id:sub(12)
        local root = meta.vault_root or (ctx.session and ctx.session.root)
        if not root or target == "" then
            return true
        end
        local clean = normalize_path(target)
        if not clean:match("%.md$") then
            clean = clean .. ".md"
        end
        local base_dir = norm_abs(root)
        local rel = clean
        if not clean:find("/", 1, true) and meta.folder and meta.folder ~= ""
        then
            rel = join_rel(meta.folder, clean)
        end
        local abs_path = base_dir .. "/" .. rel
        if not uv.fs_stat(abs_path) then
            if not require("graph.paths").is_inside(base_dir, abs_path) then
                vim.notify(
                    "graph.nvim: not creating a note outside the vault: "
                        .. rel,
                    vim.log.levels.WARN
                )
                return true
            end
            vim.fn.mkdir(vim.fn.fnamemodify(abs_path, ":h"), "p")
            local fd = uv.fs_open(abs_path, "w", 420)
            if fd then
                local title = basename(clean):gsub("%.md$", "")
                uv.fs_write(fd, "# " .. title .. "\n", 0)
                uv.fs_close(fd)
            end
        end
        local window = require("graph.window")
        local origin = (
            ctx.session
            and ctx.session.win_handle
            and ctx.session.win_handle.origin_win
        ) or (ctx.session and ctx.session.origin_win)
        if ctx.session and ctx.session.keep_open == false and ctx.close then
            ctx.close()
        end
        window.open_file(origin, abs_path, ev.action)
        if ctx.refresh then
            ctx.refresh()
        end
        return true
    end

    return false
end

--- Finds the lines in note `ctx.source` linking to `ctx.target`: wikilinks
--- and markdown links resolving to it, `#tag` mentions (or frontmatter tag
--- entries) for tag nodes, and matching `[[...]]` for unresolved notes.
---@param ctx GraphRefContext
---@return GraphRef[]
function M.find_references(ctx)
    local refs_mod = require("graph.refs")
    local root = ctx.root and norm_abs(ctx.root)
    if not root then
        return {}
    end
    if not (M._last and M._last.root == root) then
        M.scan({ root = root, config = ctx.config })
    end
    local idx = M._last and M._last.idx
    if not idx then
        return {}
    end
    local src, dst = ctx.source, ctx.target
    local path = ctx.source_meta.path or (root .. "/" .. src)
    local lines = ctx.read_lines(path)
    local tag = dst:match("^tag:(.+)$")
    local unresolved = dst:match("^unresolved:(.+)$")
    local in_frontmatter = lines[1] == "---"

    local refs = {}
    for lnum, line in ipairs(lines) do
        local needle
        if tag then
            local low = line:lower()
            local esc = vim.pesc(tag)
            if low:find("#" .. esc .. "%f[^%w_%-/]") then
                needle = "#" .. tag
            elseif
                in_frontmatter
                and lnum > 1
                and low:find("%f[%w_]" .. esc .. "%f[^%w_%-/]")
            then
                needle = tag
            end
        else
            local _, wikis, mds = extract_note_refs(line, {})
            for _, ref in ipairs(wikis) do
                local match
                if unresolved then
                    match = normalize_path(ref.target):lower() == unresolved
                else
                    match = resolve_wikilink(src, ref.target, idx) == dst
                end
                if match then
                    needle = ref.target
                    break
                end
            end
            if not needle and not unresolved then
                for _, target in ipairs(mds) do
                    if resolve_wikilink(src, target, idx) == dst then
                        needle = target
                        break
                    end
                end
            end
        end
        if needle then
            table.insert(refs, refs_mod.make_ref(path, lnum, line, needle))
        end
        if lnum > 1 and line == "---" then
            in_frontmatter = false
        end
    end
    return refs
end

return M

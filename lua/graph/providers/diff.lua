--- Git diff blast-radius provider: shows changed files and their N-hop
--- neighborhood in the project import graph.

local git_mod = require("graph.git")
local project = require("graph.providers.project")

local M = {
    name = "diff",
}

M.find_root = project.find_root
M.to_relative = project.to_relative
M.find_references = project.find_references

--- Resolves the configured BFS hop depth (`0..=6`), defaulting to `1`.
---@param cfg GraphConfig|nil
---@return integer
local function resolve_depth(cfg)
    local raw = nil
    if cfg and cfg.diff and cfg.diff.diff_depth ~= nil then
        raw = cfg.diff.diff_depth
    elseif cfg and cfg.git and cfg.git.diff_depth ~= nil then
        raw = cfg.git.diff_depth
    end
    local n = tonumber(raw)
    if n == nil then
        return 1
    end
    return math.max(0, math.min(6, math.floor(n)))
end

--- Resolves the optional git base ref (`cfg.diff.base` or `cfg.git.base`).
---@param cfg GraphConfig|nil
---@return string|nil
local function resolve_base(cfg)
    local base = (cfg and cfg.diff and cfg.diff.base)
        or (cfg and cfg.git and cfg.git.base)
    if type(base) == "string" and base ~= "" then
        return base
    end
    return nil
end

--- Exposes runtime-toggleable options for the drawer's Provider tab.
---@param cfg GraphConfig|nil
---@return table[]
function M.get_options(cfg)
    local depth = resolve_depth(cfg)
    return {
        {
            key = "diff_depth",
            label = "Blast hops",
            type = "choice",
            value = tostring(depth),
            choices = { "0", "1", "2", "3", "4" },
        },
    }
end

--- Appends `tag` to `tags` if not already present.
---@param tags string[]
---@param tag string
local function add_tag(tags, tag)
    for _, existing in ipairs(tags) do
        if existing == tag then
            return
        end
    end
    table.insert(tags, tag)
end

--- Scans the project graph and restricts it to git-changed files plus all
--- nodes within `diff_depth` undirected import hops.
---@param ctx table
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local cfg = ctx.config or require("graph.config").get()
    local root = ctx.root or project.find_root(ctx.active_path)
    local depth = resolve_depth(cfg)
    local base = resolve_base(cfg)

    local full = project.scan(ctx)
    local changed = {}
    for rel in pairs(git_mod.status(root)) do
        changed[rel] = true
    end
    if base then
        for rel in pairs(git_mod.diff_files(root, base)) do
            changed[rel] = true
        end
    end

    local adj = {}
    for _, e in ipairs(full.edges or {}) do
        adj[e.source] = adj[e.source] or {}
        adj[e.target] = adj[e.target] or {}
        table.insert(adj[e.source], e.target)
        table.insert(adj[e.target], e.source)
    end

    local dist = {}
    local queue = {}
    local changed_ids = {}
    for _, node in ipairs(full.nodes or {}) do
        if changed[node.id] then
            dist[node.id] = 0
            table.insert(queue, node.id)
            table.insert(changed_ids, node.id)
        end
    end
    table.sort(changed_ids)

    local head = 1
    while head <= #queue do
        local u = queue[head]
        head = head + 1
        local d = dist[u]
        if d < depth then
            for _, v in ipairs(adj[u] or {}) do
                if dist[v] == nil then
                    dist[v] = d + 1
                    table.insert(queue, v)
                end
            end
        end
    end

    local nodes = {}
    for _, node in ipairs(full.nodes or {}) do
        if dist[node.id] ~= nil then
            if changed[node.id] then
                node.tags = node.tags or {}
                add_tag(node.tags, "git:changed")
            end
            table.insert(nodes, node)
        end
    end

    local edges = {}
    for _, e in ipairs(full.edges or {}) do
        if dist[e.source] ~= nil and dist[e.target] ~= nil then
            table.insert(edges, e)
        end
    end

    local focus = nil
    if full.initial_focus and dist[full.initial_focus] ~= nil then
        focus = full.initial_focus
    elseif #changed_ids > 0 then
        focus = changed_ids[1]
    elseif #nodes > 0 then
        focus = nodes[1].id
    end

    return {
        nodes = nodes,
        edges = edges,
        initial_focus = focus,
    }
end

return M

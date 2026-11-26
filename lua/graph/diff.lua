--- Graph topology diff helper emitting minimal `EngineCommand` batches.

local M = {}

--- Deep structural equality check safe for nested metadata tables and arrays.
---@param a any
---@param b any
---@return boolean
local function eq(a, b)
    if a == b then
        return true
    end
    if type(a) ~= "table" or type(b) ~= "table" then
        return false
    end
    for k, v in pairs(a) do
        if not eq(v, b[k]) then
            return false
        end
    end
    for k in pairs(b) do
        if a[k] == nil then
            return false
        end
    end
    return true
end

--- Builds an undirected canonical lookup key matching `graph-engine`.
---@param a string
---@param b string
---@return string
local function edge_key(a, b)
    if a <= b then
        return a .. "\0" .. b
    end
    return b .. "\0" .. a
end

--- Returns true when two `NodeInput` tables have identical rendered properties.
---@param a table
---@param b table
---@return boolean
local function same_node(a, b)
    return a.label == b.label
        and a.subtitle == b.subtitle
        and a.group == b.group
        and a.kind == b.kind
        and a.parent == b.parent
        and a.color == b.color
        and a.size == b.size
        and (a.active == true) == (b.active == true)
        and (a.pinned == true) == (b.pinned == true)
        and eq(a.tags or {}, b.tags or {})
        and eq(a.metadata, b.metadata)
end

--- Returns true when two `EdgeInput` tables have identical rendered properties.
---@param a table
---@param b table
---@return boolean
local function same_edge(a, b)
    return a.source == b.source
        and a.target == b.target
        and a.weight == b.weight
        and a.color == b.color
        and a.label == b.label
        and a.kind == b.kind
        and (a.directed == true) == (b.directed == true)
end

--- Computes the minimal ordered list of `EngineCommand` payloads to transform
--- `prev_graph` into `next_graph`.
---@param prev_graph table|nil
---@param next_graph table
---@return table[]
function M.compute(prev_graph, next_graph)
    local prev_nodes = (prev_graph and prev_graph.nodes) or {}
    local prev_edges = (prev_graph and prev_graph.edges) or {}
    local next_nodes = next_graph.nodes or {}
    local next_edges = next_graph.edges or {}

    local prev_node_map = {}
    for _, node in ipairs(prev_nodes) do
        if type(node.id) == "string" and node.id ~= "" then
            prev_node_map[node.id] = node
        end
    end

    local next_node_map = {}
    local upsert_nodes = {}
    for _, node in ipairs(next_nodes) do
        if type(node.id) == "string" and node.id ~= "" then
            next_node_map[node.id] = node
            local old = prev_node_map[node.id]
            if not old or not same_node(old, node) then
                table.insert(upsert_nodes, node)
            end
        end
    end

    local remove_nodes = {}
    local removed_set = {}
    for _, node in ipairs(prev_nodes) do
        if
            type(node.id) == "string"
            and node.id ~= ""
            and not next_node_map[node.id]
        then
            removed_set[node.id] = true
            table.insert(remove_nodes, node.id)
        end
    end

    local prev_edge_map = {}
    for _, edge in ipairs(prev_edges) do
        if
            type(edge.source) == "string"
            and type(edge.target) == "string"
            and edge.source ~= edge.target
        then
            prev_edge_map[edge_key(edge.source, edge.target)] = edge
        end
    end

    local next_edge_map = {}
    local upsert_edges = {}
    for _, edge in ipairs(next_edges) do
        if
            type(edge.source) == "string"
            and type(edge.target) == "string"
            and edge.source ~= edge.target
        then
            local k = edge_key(edge.source, edge.target)
            next_edge_map[k] = edge
            local old = prev_edge_map[k]
            if not old or not same_edge(old, edge) then
                table.insert(upsert_edges, edge)
            end
        end
    end

    local remove_edges = {}
    for _, edge in ipairs(prev_edges) do
        if
            type(edge.source) == "string"
            and type(edge.target) == "string"
            and edge.source ~= edge.target
        then
            local k = edge_key(edge.source, edge.target)
            local dropped = removed_set[edge.source]
                or removed_set[edge.target]
            if not dropped and not next_edge_map[k] then
                table.insert(remove_edges, {
                    source = edge.source,
                    target = edge.target,
                })
            end
        end
    end

    local cmds = {}
    if #remove_edges > 0 then
        table.insert(cmds, { cmd = "remove_edges", edges = remove_edges })
    end
    if #remove_nodes > 0 then
        table.insert(cmds, { cmd = "remove_nodes", ids = remove_nodes })
    end
    if #upsert_nodes > 0 then
        table.insert(cmds, { cmd = "upsert_nodes", nodes = upsert_nodes })
    end
    if #upsert_edges > 0 then
        table.insert(cmds, { cmd = "upsert_edges", edges = upsert_edges })
    end
    return cmds
end

return M

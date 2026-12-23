--- Extensible provider registry for converting data sources into GraphInput.
---
--- Providers produce tables matching the `graph-engine` JSON input schema:
--- `{ nodes = {...}, edges = {...}, initial_focus = ... }`.

local M = {}

---@class GraphProvider
---@field name string Unique provider identifier.
---@field detect? fun(root: string): boolean Optional auto-detection predicate.
---@field find_root? fun(start_path: string|nil): string Optional root resolver.
---@field scan fun(ctx: table): table Produces a GraphInput table.
---@field scan_async? fun(ctx: table, cb: fun(graph: table)) Optional
---non-blocking scan (e.g. LSP requests); preferred over `scan` when live.
---@field find_references? fun(ctx: GraphRefContext): GraphRef[] Optional:
---where `ctx.source` references `ctx.target`, for edge clicks (see
---`graph.refs`). Without it, a plain text search is used.

---@type table<string, GraphProvider>
local registry = {}

--- Registers a graph provider by name.
---@param name string
---@param provider GraphProvider
function M.register(name, provider)
    assert(
        type(name) == "string" and name ~= "",
        "graph.nvim: provider name must be a non-empty string"
    )
    assert(
        type(provider) == "table" and type(provider.scan) == "function",
        "graph.nvim: provider must expose a scan(ctx) function"
    )
    registry[name] = provider
end

--- Looks up a registered provider by `name`.
---@param name string
---@return GraphProvider|nil
function M.get(name)
    return registry[name]
end

--- Returns sorted names of all registered providers.
---@return string[]
function M.list()
    local names = {}
    for name in pairs(registry) do
        table.insert(names, name)
    end
    table.sort(names)
    return names
end

--- Resolves a provider by explicit `preferred` name (except `"auto"`),
--- `detect(root)`, or the default `"project"` provider.
---@param preferred? string
---@param root? string
---@return GraphProvider
function M.resolve(preferred, root)
    if preferred and preferred ~= "" and preferred ~= "auto" then
        local found = registry[preferred]
        if found then
            return found
        end
        error("graph.nvim: unknown provider '" .. preferred .. "'")
    end

    if root then
        for _, name in ipairs(M.list()) do
            if name ~= "project" then
                local prov = registry[name]
                if prov.detect and prov.detect(root) then
                    return prov
                end
            end
        end
    end

    return assert(
        registry["project"],
        "graph.nvim: default 'project' provider is missing"
    )
end

-- Register built-in providers.
M.register("diff", require("graph.providers.diff"))
M.register("obsidian", require("graph.providers.obsidian"))
M.register("project", require("graph.providers.project"))
M.register("symbols", require("graph.providers.symbols"))
M.register("lsp", require("graph.providers.lsp"))

return M

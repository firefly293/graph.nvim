--- Git working-tree status, diff file listing, and commit churn helpers.

local M = {}

local uv = vim.uv or vim.loop

---@class GraphGitStatus
---@field staged boolean
---@field modified boolean
---@field untracked boolean
---@field conflict boolean

--- Normalizes a path to forward slashes without leading `./` or `/`.
---@param path string
---@return string
local function norm_rel(path)
    return path:gsub("\\", "/"):gsub("^%./", ""):gsub("^/+", "")
end

--- Normalizes a directory root without trailing slash.
---@param root string
---@return string
local function norm_root(root)
    return root:gsub("\\", "/"):gsub("/+$", "")
end

--- Builds the `git -C <root> ...` argv list. A cloned project may contain a
--- planted bare repository, whose config could name programs for git to run:
--- refuse those, and never run a file monitor.
---@param root string
---@param args string[]
---@return string[]
function M.argv(root, args)
    local cmd = {
        "git",
        "-c",
        "safe.bareRepository=explicit",
        "-c",
        "core.fsmonitor=false",
        "-C",
        root,
    }
    for _, a in ipairs(args) do
        table.insert(cmd, a)
    end
    return cmd
end

--- Runs `git -C <root> ...` synchronously, returning stdout or `nil`.
---@param root string
---@param args string[]
---@param timeout? integer
---@return string|nil
local function run_git(root, args, timeout)
    if
        type(root) ~= "string"
        or root == ""
        or vim.fn.executable("git") ~= 1
    then
        return nil
    end
    local ok, res = pcall(function()
        return vim.system(M.argv(root, args), { text = false })
            :wait(timeout or 2000)
    end)
    if not ok or type(res) ~= "table" or res.code ~= 0 then
        return nil
    end
    return res.stdout or ""
end

--- Parses `git status --porcelain=v1 -z` stdout into `{ [rel] = status }`.
---@param stdout string|nil
---@return table<string, GraphGitStatus>
function M.parse_porcelain_z(stdout)
    local out = {}
    if type(stdout) ~= "string" or stdout == "" then
        return out
    end
    local len = #stdout
    local idx = 1
    while idx <= len do
        local nul = stdout:find("\0", idx, true) or (len + 1)
        local entry = stdout:sub(idx, nul - 1)
        idx = nul + 1
        if #entry >= 4 then
            local x = entry:sub(1, 1)
            local y = entry:sub(2, 2)
            local rel = norm_rel(entry:sub(4))
            -- Rename and copy records emit an extra NUL-terminated old path.
            if x == "R" or x == "C" or y == "R" or y == "C" then
                local next_nul = stdout:find("\0", idx, true) or (len + 1)
                idx = next_nul + 1
            end
            if rel ~= "" and not (x == "!" and y == "!") then
                local untracked = (x == "?" and y == "?")
                local conflict = (
                    x == "U"
                    or y == "U"
                    or (x == "A" and y == "A")
                    or (x == "D" and y == "D")
                )
                local staged = not untracked
                    and not conflict
                    and x ~= " "
                    and x ~= "?"
                local modified = not untracked
                    and not conflict
                    and y ~= " "
                    and y ~= "?"
                if untracked or conflict or staged or modified then
                    out[rel] = {
                        staged = staged,
                        modified = modified,
                        untracked = untracked,
                        conflict = conflict,
                    }
                end
            end
        end
    end
    return out
end

--- `git status` arguments, limited to files under the `-C` directory.
local STATUS_ARGS = {
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
    "--",
    ".",
}

--- `git rev-parse` arguments printing the `-C` directory's path inside its
--- repository (`sub/dir/`, or empty at the top level).
local PREFIX_ARGS = { "rev-parse", "--show-prefix" }

--- Rebases repo-relative `statuses` onto the directory `prefix_out` (from
--- `PREFIX_ARGS`) names. Porcelain paths are always relative to the
--- repository, while node IDs are relative to a root that may be nested.
---@param statuses table<string, GraphGitStatus>
---@param prefix_out string|nil
---@return table<string, GraphGitStatus>
local function rebase(statuses, prefix_out)
    local prefix = (prefix_out or ""):gsub("\r?\n$", "")
    if prefix == "" then
        return statuses
    end
    local out = {}
    for rel, status in pairs(statuses) do
        if rel:sub(1, #prefix) == prefix then
            out[rel:sub(#prefix + 1)] = status
        end
    end
    return out
end

--- Returns working-tree git status keyed by normalized `root`-relative path.
---@param root string|nil
---@return table<string, GraphGitStatus>
function M.status(root)
    if type(root) ~= "string" or root == "" then
        return {}
    end
    local statuses = M.parse_porcelain_z(run_git(root, STATUS_ARGS))
    if next(statuses) == nil then
        return statuses
    end
    return rebase(statuses, run_git(root, PREFIX_ARGS))
end

--- Runs `git status` asynchronously and invokes `cb(statuses)` on the main
--- loop.
---@param root string|nil
---@param cb fun(statuses: table<string, GraphGitStatus>)
function M.status_async(root, cb)
    if
        type(root) ~= "string"
        or root == ""
        or vim.fn.executable("git") ~= 1
    then
        cb({})
        return
    end
    local function run(args, on_stdout)
        local ok = pcall(
            vim.system,
            M.argv(root, args),
            { text = false },
            vim.schedule_wrap(function(res)
                if type(res) ~= "table" or res.code ~= 0 then
                    cb({})
                    return
                end
                on_stdout(res.stdout)
            end)
        )
        if not ok then
            cb({})
        end
    end
    run(STATUS_ARGS, function(stdout)
        local statuses = M.parse_porcelain_z(stdout)
        if next(statuses) == nil then
            cb(statuses)
            return
        end
        run(PREFIX_ARGS, function(prefix)
            cb(rebase(statuses, prefix))
        end)
    end)
end

--- Returns the set of `root`-relative paths differing from `base` (e.g. `HEAD`,
--- `main`, `HEAD~3`).
---@param root string|nil
---@param base string|nil
---@return table<string, boolean>
function M.diff_files(root, base)
    local out = {}
    if
        type(root) ~= "string"
        or root == ""
        or type(base) ~= "string"
        or base == ""
        -- May come from a project's config: never let it become an option,
        -- such as `--output=<file>`.
        or base:sub(1, 1) == "-"
    then
        return out
    end
    local stdout = run_git(root, {
        "diff",
        "--name-only",
        "--relative",
        "-z",
        base,
        "--",
    })
    if not stdout or stdout == "" then
        return out
    end
    local len = #stdout
    local idx = 1
    while idx <= len do
        local nul = stdout:find("\0", idx, true) or (len + 1)
        local rel = norm_rel(stdout:sub(idx, nul - 1))
        idx = nul + 1
        if rel ~= "" then
            out[rel] = true
        end
    end
    return out
end

--- Resolves `abs_path` relative to `prefixes`, caching symlinked directories
--- once per directory.
---@param abs_path string
---@param prefixes string[]
---@param real_dirs table<string, string|false>
---@return string|nil
local function strip_root(abs_path, prefixes, real_dirs)
    local norm = vim.fs.normalize(abs_path)
    for _, prefix in ipairs(prefixes) do
        if norm:sub(1, #prefix) == prefix then
            return norm_rel(norm:sub(#prefix + 1))
        end
    end
    local dir, base = norm:match("^(.*)/([^/]+)$")
    if not dir then
        return nil
    end
    if real_dirs[dir] == nil then
        real_dirs[dir] = uv.fs_realpath(dir) or false
    end
    if not real_dirs[dir] then
        return nil
    end
    local real_path = real_dirs[dir] .. "/" .. base
    for _, prefix in ipairs(prefixes) do
        if real_path:sub(1, #prefix) == prefix then
            return norm_rel(real_path:sub(#prefix + 1))
        end
    end
    return nil
end

--- Maps git working-tree statuses onto `{ [node_id] = status }` for `graph`.
---@param root string|nil
---@param graph { nodes: table[] }|nil
---@param by_rel? table<string, GraphGitStatus>
---@return table<string, GraphGitStatus>
function M.node_statuses(root, graph, by_rel)
    local out = {}
    if type(root) ~= "string" or root == "" then
        return out
    end
    if not graph or type(graph.nodes) ~= "table" then
        return out
    end
    by_rel = by_rel or M.status(root)
    if next(by_rel) == nil then
        return out
    end

    local prefixes = { norm_root(vim.fs.normalize(root)) .. "/" }
    local real_root = uv.fs_realpath(root)
    if real_root then
        local rp = norm_root(real_root) .. "/"
        if rp ~= prefixes[1] then
            table.insert(prefixes, rp)
        end
    end
    local real_dirs = {}

    for _, node in ipairs(graph.nodes) do
        local meta = type(node.metadata) == "table" and node.metadata or {}
        local status = nil
        if type(meta.path) == "string" and meta.path ~= "" then
            local rel = strip_root(meta.path, prefixes, real_dirs)
            if rel then
                status = by_rel[rel]
            end
        end
        if not status and type(node.id) == "string" then
            status = by_rel[norm_rel(node.id)]
        end
        if status then
            out[node.id] = status
        end
    end
    return out
end

--- Counts per-file (`root`-relative) touches across the last `commits` commits
--- in `root`.
---@param root string|nil
---@param commits? integer
---@return table<string, integer>
function M.churn(root, commits)
    local counts = {}
    if type(root) ~= "string" or root == "" then
        return counts
    end
    local limit = math.max(1, math.floor(tonumber(commits) or 200))
    local stdout = run_git(root, {
        "log",
        "--name-only",
        "--relative",
        "--pretty=format:",
        "-n",
        tostring(limit),
    }, 4000)
    if not stdout or stdout == "" then
        return counts
    end
    for line in stdout:gmatch("[^\r\n]+") do
        local rel = norm_rel(line)
        if rel ~= "" then
            counts[rel] = (counts[rel] or 0) + 1
        end
    end
    return counts
end

--- Maps a file's churn count to a smooth node size multiplier in `[0.8, 2.4]`.
---@param count integer
---@param max_count integer
---@return number
function M.churn_size(count, max_count)
    if not max_count or max_count <= 0 then
        return 1.0
    end
    local ratio = math.log(1 + math.max(0, count or 0))
        / math.log(1 + max_count)
    return 0.8 + 1.6 * ratio
end

return M

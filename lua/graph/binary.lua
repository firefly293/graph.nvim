--- Binary discovery, version inspection, and Cargo build helper.

local M = {}

local uv = vim.uv or vim.loop

--- Returns `true` if `path` points to a readable, executable regular file.
---@param path string|nil
---@return boolean
local function is_executable(path)
    if type(path) ~= "string" or path == "" then
        return false
    end
    local stat = uv.fs_stat(path)
    if not stat or stat.type ~= "file" then
        return false
    end
    return vim.fn.executable(path) == 1
end

--- Resolves the plugin repository root directory from this module's path.
---@return string
function M.plugin_root()
    local source = debug.getinfo(1, "S").source
    if source:sub(1, 1) == "@" then
        source = source:sub(2)
    end
    local abs = vim.fn.fnamemodify(source, ":p")
    -- `lua/graph/binary.lua` sits three directory hops below the repo root.
    return vim.fn.fnamemodify(abs, ":h:h:h")
end

--- Locates the `graph-engine` executable using configured, local, and `$PATH`
--- candidates.
---@param cfg? GraphConfig
---@return string|nil path, string|nil err
function M.find(cfg)
    local root = M.plugin_root()
    local is_win = vim.fn.has("win32") == 1
    local exe = is_win and "graph-engine.exe" or "graph-engine"

    local candidates = {}
    if cfg and type(cfg.binary_path) == "string" and cfg.binary_path ~= "" then
        -- Expands `~` and `$VAR`. Unlike `expand()`, never runs `backticks`.
        table.insert(candidates, vim.fs.normalize(cfg.binary_path))
    end
    table.insert(candidates, root .. "/engine/target/release/" .. exe)
    table.insert(candidates, root .. "/engine/target/debug/" .. exe)

    for _, candidate in ipairs(candidates) do
        if is_executable(candidate) then
            return candidate, nil
        end
    end

    local on_path = vim.fn.exepath(exe)
    if is_executable(on_path) then
        return on_path, nil
    end

    return nil,
        "graph-engine binary not found. Run :GraphInstall or set binary_path."
end

--- Queries `bin_path --version` and returns its trimmed single-line output.
---@param bin_path string
---@return string|nil
function M.version(bin_path)
    if not is_executable(bin_path) then
        return nil
    end
    local res = vim.system({ bin_path, "--version" }, { text = true }):wait()
    if res.code ~= 0 or not res.stdout then
        return nil
    end
    return vim.trim(res.stdout)
end

--- Builds `graph-engine` asynchronously via `cargo build --release`.
---@param opts? { on_done?: fun(ok: boolean, info: string) }
function M.build(opts)
    opts = opts or {}
    local root = M.plugin_root()
    local manifest = root .. "/engine/Cargo.toml"

    if vim.fn.executable("cargo") ~= 1 then
        local msg = "cargo not found on $PATH; install Rust to build"
        vim.notify("graph.nvim: " .. msg, vim.log.levels.ERROR)
        if opts.on_done then
            opts.on_done(false, msg)
        end
        return
    end

    vim.notify("graph.nvim: building graph-engine...", vim.log.levels.INFO)
    vim.system(
        { "cargo", "build", "--release", "--manifest-path", manifest },
        { text = true },
        function(res)
            vim.schedule(function()
                if res.code == 0 then
                    local bin_path = M.find({ binary_path = nil })
                        or (root .. "/engine/target/release/graph-engine")
                    vim.notify(
                        "graph.nvim: built " .. bin_path,
                        vim.log.levels.INFO
                    )
                    if opts.on_done then
                        opts.on_done(true, bin_path)
                    end
                else
                    local err = vim.trim(res.stderr or res.stdout or "failed")
                    vim.notify(
                        "graph.nvim: build failed: " .. err,
                        vim.log.levels.ERROR
                    )
                    if opts.on_done then
                        opts.on_done(false, err)
                    end
                end
            end)
        end
    )
end

return M

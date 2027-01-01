--- `:checkhealth graph` diagnostics for graph.nvim.

local binary = require("graph.binary")
local config = require("graph.config")
local providers = require("graph.providers")

local M = {}

--- Describes the system and terminal, for bug reports.
---@return string system, string terminal
local function environment()
    local sys = (vim.uv or vim.loop).os_uname()
    local system = ("%s %s (%s)"):format(sys.sysname, sys.release, sys.machine)

    local env = vim.env
    local parts = { "TERM=" .. (env.TERM or "unset") }
    -- Inside tmux, this names tmux rather than the terminal around it.
    if env.TERM_PROGRAM and env.TERM_PROGRAM ~= "tmux" then
        local version = env.TERM_PROGRAM_VERSION
        table.insert(
            parts,
            env.TERM_PROGRAM .. (version and " " .. version or "")
        )
    elseif env.WT_SESSION then
        table.insert(parts, "Windows Terminal")
    end
    if env.TMUX then
        table.insert(parts, "in tmux")
    end
    if env.SSH_CONNECTION or env.SSH_TTY then
        table.insert(parts, "over SSH")
    end
    return system, table.concat(parts, ", ")
end

--- Runs Neovim health checks for `graph.nvim`.
function M.check()
    vim.health.start("graph.nvim")

    if vim.fn.has("nvim-0.10") == 1 then
        local ver = vim.version()
        vim.health.ok(
            string.format("Neovim %d.%d.%d", ver.major, ver.minor, ver.patch)
        )
    else
        vim.health.error("Neovim >= 0.10.0 is required")
    end

    local system, terminal = environment()
    vim.health.info("System: " .. system)
    vim.health.info("Terminal: " .. terminal)

    local cfg = config.get()
    local bin_path, bin_err = binary.find(cfg)
    if bin_path then
        local ver = binary.version(bin_path) or "unknown version"
        vim.health.ok(string.format("graph-engine: %s (%s)", bin_path, ver))
        local wanted = require("graph.install").version(binary.plugin_root())
        if wanted and ver ~= "graph-engine " .. wanted then
            vim.health.warn(
                "the plugin is version " .. wanted .. ", unlike its engine",
                { "Run :GraphInstall" }
            )
        end
    else
        vim.health.error(
            bin_err or "graph-engine binary not found",
            { "Run :GraphInstall" }
        )
    end

    if vim.fn.executable("cargo") == 1 then
        vim.health.ok("cargo available on $PATH")
    else
        vim.health.info("cargo not found (needed only to compile the engine)")
    end

    if vim.fn.executable("git") == 1 then
        vim.health.ok("git available (fast .gitignore-aware scanning enabled)")
    else
        vim.health.info("git not found; using built-in vim.uv file walker")
    end

    if vim.o.mouse == "" then
        vim.health.warn(
            "mouse is disabled (mouse=''); hover, drag, and scroll require it"
        )
    else
        vim.health.ok("mouse enabled (" .. vim.o.mouse .. ")")
    end

    if vim.o.termguicolors then
        vim.health.ok("termguicolors enabled (exact 24-bit theme colors)")
    else
        vim.health.warn(
            "termguicolors is off; graph colors are approximated to 256 colors",
            { "Add `vim.o.termguicolors = true` to your config" }
        )
    end

    vim.health.info(
        "Registered providers: " .. table.concat(providers.list(), ", ")
    )
end

return M

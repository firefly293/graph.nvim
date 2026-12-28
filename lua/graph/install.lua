--- Installs `graph-engine`: downloads the release matching the plugin, or
--- compiles it when there is none.

local M = {}

local uv = vim.uv or vim.loop

local RELEASES = "https://github.com/firefly293/graph.nvim/releases/download"

--- Release target triples by `uname` system and machine.
local TARGETS = {
    Linux = {
        x86_64 = "x86_64-unknown-linux-gnu",
        aarch64 = "aarch64-unknown-linux-gnu",
        arm64 = "aarch64-unknown-linux-gnu",
    },
    Darwin = {
        x86_64 = "x86_64-apple-darwin",
        arm64 = "aarch64-apple-darwin",
    },
    Windows_NT = {
        x86_64 = "x86_64-pc-windows-msvc",
        AMD64 = "x86_64-pc-windows-msvc",
    },
}

--- Returns the release asset for a system, or `nil` if none is published.
---@param sysname string
---@param machine string
---@return string|nil
function M.asset(sysname, machine)
    local target = (TARGETS[sysname] or {})[machine]
    if not target then
        return nil
    end
    local ext = sysname == "Windows_NT" and "zip" or "tar.gz"
    return ("graph-engine-%s.%s"):format(target, ext)
end

--- Returns the version in `engine/Cargo.toml`.
---@param root string
---@return string|nil
function M.version(root)
    local ok, lines = pcall(vim.fn.readfile, root .. "/engine/Cargo.toml")
    for _, line in ipairs(ok and lines or {}) do
        local version = line:match("^version%s*=%s*\"([^\"]+)\"")
        if version then
            return version
        end
    end
    return nil
end

--- Runs `cmd`, suspending the current coroutine until it exits.
---@param cmd string[]
---@return boolean ok, string output Standard output, or the error.
local function run(cmd)
    local co = coroutine.running()
    local spawned, err = pcall(vim.system, cmd, {}, function(res)
        vim.schedule(function()
            coroutine.resume(co, res)
        end)
    end)
    if not spawned then
        return false, tostring(err)
    end
    local res = coroutine.yield()
    if res.code ~= 0 then
        local text = vim.trim(res.stderr or "")
        return false, text ~= "" and text or ("exit code " .. res.code)
    end
    return true, vim.trim(res.stdout or "")
end

--- Downloads `url` to `path`, over HTTPS only.
---@param url string
---@param path string
---@return boolean ok, string err
local function download(url, path)
    return run({
        "curl",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--connect-timeout",
        "15",
        "--max-time",
        "180",
        "--output",
        path,
        url,
    })
end

--- Returns whether the engine source at `root` is that of release `version`.
--- Plugins installed without git are taken to be releases.
---@param root string
---@param version string
---@return boolean
local function is_release(root, version)
    if not uv.fs_stat(root .. "/.git") then
        return true
    end
    -- Tree and file hashes, so partial clones need not fetch anything.
    for _, path in ipairs({ "engine/src", "engine/Cargo.lock" }) do
        local ok, hashes = run({
            "git",
            "-C",
            root,
            "rev-parse",
            ("v%s:%s"):format(version, path),
            "HEAD:" .. path,
        })
        local released, current = hashes:match("^(%x+)%s+(%x+)$")
        if not ok or not released or released ~= current then
            return false
        end
    end
    local ok, changes =
        run({ "git", "-C", root, "status", "--porcelain", "--", "engine/src" })
    return ok and changes == ""
end

--- Reads the whole file at `path`.
---@param path string
---@return string|nil
local function read(path)
    local fd = io.open(path, "rb")
    local data = fd and fd:read("*a")
    if fd then
        fd:close()
    end
    return data
end

--- Returns the SHA-256 of the file at `path` in lowercase hex.
---@param path string
---@return string|nil
local function sha256(path)
    local ok, hash = pcall(vim.fn.sha256, read(path) or "")
    if ok then
        return hash
    end
    -- Neovim 0.10 cannot hash binary data.
    for _, cmd in ipairs({
        { "sha256sum", path },
        { "shasum", "-a", "256", path },
        { "certutil", "-hashfile", path, "SHA256" },
    }) do
        local ran, output = run(cmd)
        for word in (ran and output or ""):gmatch("%x+") do
            if #word == 64 then
                return word:lower()
            end
        end
    end
    return nil
end

--- Moves `staged` to `target`. Windows cannot replace a running program, but
--- can rename it out of the way.
---@param staged string
---@param target string
---@return boolean ok, string|nil err
local function replace(staged, target)
    if uv.fs_rename(staged, target) then
        return true
    end
    uv.fs_unlink(target .. ".old")
    uv.fs_rename(target, target .. ".old")
    local ok, err = uv.fs_rename(staged, target)
    return ok ~= nil, err
end

--- Downloads, checks, and installs the engine of release `version`.
---@param root string
---@param version string
---@param tmp string Private directory for the downloads.
---@param fetch fun(url: string, path: string): boolean, string
---@return string|nil path, string|nil err
local function install_release(root, version, tmp, fetch)
    local sys = uv.os_uname()
    local asset = M.asset(sys.sysname, sys.machine)
    if not asset then
        return nil, ("no download for %s %s"):format(sys.sysname, sys.machine)
    end

    local archive, sums = tmp .. "/" .. asset, tmp .. "/SHA256SUMS.txt"
    local base = ("%s/v%s/"):format(RELEASES, version)
    for name, path in pairs({ ["SHA256SUMS.txt"] = sums, [asset] = archive }) do
        local ok, err = fetch(base .. name, path)
        if not ok then
            return nil, ("could not download %s: %s"):format(name, err)
        end
    end

    local expected
    for hash, name in (read(sums) or ""):gmatch("(%x+)%s+%*?(%S+)") do
        if name == asset then
            expected = hash:lower()
        end
    end
    if not expected or sha256(archive) ~= expected then
        return nil, asset .. " does not match its published checksum"
    end

    local windows = sys.sysname == "Windows_NT"
    local suffix = windows and ".exe" or ""
    -- Git's `tar`, often first on Windows' PATH, cannot read zip files.
    local tar = windows
            and (vim.env.SystemRoot or "C:\\Windows") .. "\\System32\\tar.exe"
        or "tar"
    local exe = "graph-engine" .. suffix
    local unpacked, tar_err = run({ tar, "-xf", archive, "-C", tmp, exe })
    if not unpacked then
        return nil, "could not unpack " .. asset .. ": " .. tar_err
    end

    -- Where Cargo puts it too, so the newest install always wins.
    local dir = root .. "/engine/target/release"
    vim.fn.mkdir(dir, "p")
    local staged = dir .. "/graph-engine-download" .. suffix
    local copied, copy_err = uv.fs_copyfile(tmp .. "/" .. exe, staged)
    if not copied then
        return nil, copy_err
    end
    uv.fs_chmod(staged, 493)
    local runs, output = run({ staged, "--version" })
    if not runs or output ~= "graph-engine " .. version then
        uv.fs_unlink(staged)
        return nil, "the downloaded engine does not run here: " .. output
    end
    local target = dir .. "/" .. exe
    local replaced, replace_err = replace(staged, target)
    if not replaced then
        uv.fs_unlink(staged)
        return nil, replace_err
    end
    return target
end

---@class GraphInstallOpts
---@field on_done? fun(ok: boolean, info: string) `info` is the path or error.
---@field root? string Plugin directory.
---@field fetch? fun(url: string, path: string): boolean, string
---@field build? fun(opts: { on_done: fun(ok: boolean, info: string) })

--- Installs the engine without blocking: downloads it if the plugin is at a
--- release, else compiles it if Cargo is available.
---@param opts? GraphInstallOpts
function M.install(opts)
    opts = opts or {}
    local root = opts.root
        or vim.fn.fnamemodify(
            debug.getinfo(1, "S").source:sub(2),
            ":p:h:h:h"
        )
    local build = opts.build or require("graph.binary").build

    local function notify(message, level)
        vim.notify("graph.nvim: " .. message, vim.log.levels[level or "INFO"])
    end
    local function finish(ok, info)
        if opts.on_done then
            opts.on_done(ok, info)
        end
    end

    local function install()
        local version = M.version(root)
        if not version then
            local err = "no version in " .. root .. "/engine/Cargo.toml"
            notify(err, "ERROR")
            return finish(false, err)
        end
        local can_build = opts.build ~= nil or vim.fn.executable("cargo") == 1
        local released = is_release(root, version)
        if not released and can_build then
            notify("not at a release, so compiling the engine")
            return build({ on_done = finish })
        end

        notify("downloading graph-engine " .. version .. "...")
        local tmp = vim.fn.tempname()
        vim.fn.mkdir(tmp, "p", 448)
        local called, path, err = pcall(
            install_release,
            root,
            version,
            tmp,
            opts.fetch or download
        )
        vim.fn.delete(tmp, "rf")
        if not called then
            path, err = nil, tostring(path)
        end
        if path then
            notify("installed " .. path)
            if not released then
                notify(
                    "the engine is from release "
                        .. version
                        .. " but the plugin is not; if something breaks, "
                        .. "use a release or install Rust",
                    "WARN"
                )
            end
            return finish(true, path)
        end
        if can_build then
            notify(err .. "; compiling instead", "WARN")
            return build({ on_done = finish })
        end
        err = err .. ". Install Rust (https://rustup.rs) to compile it."
        notify(err, "ERROR")
        finish(false, err)
    end
    coroutine.wrap(install)()
end

return M

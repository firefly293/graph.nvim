--- Zero-dependency headless Neovim test suite for graph.nvim.
--- Run with: `nvim --headless -u NONE -l tests/run.lua`

local uv = vim.uv or vim.loop

--- Resolves the repository root directory from this script's path.
---@return string
local function repo_root()
    local source = debug.getinfo(1, "S").source
    if source:sub(1, 1) == "@" then
        source = source:sub(2)
    end
    return vim.fn.fnamemodify(source, ":p:h:h")
end

local ROOT = repo_root()
vim.opt.rtp:prepend(ROOT)
package.path = ROOT .. "/lua/?.lua;" .. ROOT .. "/lua/?/init.lua;"
    .. package.path

-- Layouts are saved here instead of the user's real state directory.
local STATE_DIR = vim.fn.tempname()
vim.env.XDG_STATE_HOME = STATE_DIR
assert(vim.startswith(vim.fn.stdpath("state"), STATE_DIR))

local passed = 0
local failed = 0

--- Runs a named test function and records pass/fail status.
---@param name string
---@param fn function
local function test(name, fn)
    local ok, err = pcall(fn)
    if ok then
        passed = passed + 1
        print("PASS  " .. name)
    else
        failed = failed + 1
        print("FAIL  " .. name .. "\n      " .. tostring(err))
    end
end

--- Checks that `edges` contains a link between `a` and `b` in either direction.
---@param edges table[]
---@param a string
---@param b string
---@return boolean
local function has_edge(edges, a, b)
    for _, edge in ipairs(edges) do
        if
            (edge.source == a and edge.target == b)
            or (edge.source == b and edge.target == a)
        then
            return true
        end
    end
    return false
end

--- Checks that `edges` contains a directed edge `src -> dst` of `kind`.
---@param edges table[]
---@param src string
---@param dst string
---@param kind? string
---@return boolean
local function has_directed_edge(edges, src, dst, kind)
    for _, edge in ipairs(edges) do
        if
            edge.source == src
            and edge.target == dst
            and edge.directed == true
            and (not kind or edge.kind == kind)
        then
            return true
        end
    end
    return false
end

--- Writes `content` to `path`, creating parent directories automatically.
---@param path string
---@param content string
local function write_file(path, content)
    vim.fn.mkdir(vim.fn.fnamemodify(path, ":h"), "p")
    local fd = assert(uv.fs_open(path, "w", 420))
    uv.fs_write(fd, content, 0)
    uv.fs_close(fd)
end

test("config.setup deep merges overrides and preserves defaults", function()
    local config = require("graph.config")
    local cfg = config.setup({
        window = { mode = "vsplit" },
        engine = { ui = { title = "custom" } },
    })

    assert(cfg.window.mode == "vsplit")
    assert(cfg.window.float.width == 0.85)
    assert(cfg.engine.ui.title == "custom")
    assert(cfg.live.follow_buffer == true)

    local merged = config.merge({ live = { center_on_buf_enter = true } })
    assert(merged.live.center_on_buf_enter == true)
    assert(config.get().live.center_on_buf_enter == false)
    config.setup(nil)
end)

test("theme.extract and theme.resolve respect explicit overrides", function()
    local config = require("graph.config")
    local theme = require("graph.theme")

    vim.api.nvim_set_hl(0, "Normal", { fg = 0xc8d3f5, bg = 0x0f111a })
    vim.api.nvim_set_hl(0, "Function", { fg = 0x7aa2f7 })

    local extracted = theme.extract()
    assert(extracted.bg == "#0f111a")
    assert(extracted.fg == "#c8d3f5")
    assert(extracted.accent == "#7aa2f7")

    local cfg = config.merge({
        engine = { theme = { accent = "#ff00ff" } },
    })
    local resolved = theme.resolve(cfg)
    assert(resolved.bg == "#0f111a")
    assert(resolved.accent == "#ff00ff")
    assert(resolved.terminal_bg == true)

    cfg.engine.theme.bg = "#123456"
    local pinned_bg = theme.resolve(cfg)
    assert(pinned_bg.bg == "#123456")
    assert(pinned_bg.terminal_bg == nil)
    cfg.engine.theme.bg = nil

    cfg.live.sync_colorscheme = false
    local no_sync = theme.resolve(cfg)
    assert(no_sync.bg == nil)
    assert(no_sync.terminal_bg == nil)
    assert(no_sync.accent == "#ff00ff")
end)

test("theme.extract follows the graph window's highlight group", function()
    local theme = require("graph.theme")

    vim.api.nvim_set_hl(0, "Normal", { fg = 0xc8d3f5, bg = 0x0f111a })
    vim.api.nvim_set_hl(0, "NormalFloat", { bg = 0x222436 })
    vim.api.nvim_set_hl(0, "GraphTestNormal", { bg = 0x333333 })

    local buf = vim.api.nvim_create_buf(false, true)
    local float = vim.api.nvim_open_win(buf, false, {
        relative = "editor",
        width = 10,
        height = 3,
        row = 0,
        col = 0,
    })
    assert(theme.window_group(float) == "NormalFloat")
    local float_theme = theme.extract(float)
    assert(float_theme.bg == "#222436")
    -- Missing `fg` on NormalFloat falls back to Normal, as Neovim renders it.
    assert(float_theme.fg == "#c8d3f5")

    vim.wo[float].winhighlight = "Normal:GraphTestNormal"
    assert(theme.extract(float).bg == "#333333")
    vim.wo[float].winhighlight = "NormalFloat:GraphTestNormal"
    assert(theme.extract(float).bg == "#333333")
    vim.api.nvim_win_close(float, true)

    assert(theme.extract(vim.api.nvim_get_current_win()).bg == "#0f111a")

    vim.o.background = "light"
    vim.api.nvim_set_hl(0, "Normal", {})
    vim.api.nvim_set_hl(0, "NormalFloat", {})
    local transparent = theme.extract()
    assert(transparent.bg == "#f5f5f5")
    assert(transparent.fg == "#1f2335")
    vim.o.background = "dark"
    vim.api.nvim_set_hl(0, "Normal", {})
    assert(theme.extract().bg == "#16161e")
end)

test("providers registry registers and resolves custom providers", function()
    local providers = require("graph.providers")
    assert(providers.get("project") ~= nil)

    providers.register("custom_vault", {
        name = "custom_vault",
        detect = function(root)
            return root:find("vault", 1, true) ~= nil
        end,
        scan = function()
            return { nodes = { { id = "note.md" } }, edges = {} }
        end,
    })

    local resolved = providers.resolve(nil, "/tmp/my-vault")
    assert(resolved.name == "custom_vault")
    local fallback = providers.resolve(nil, "/tmp/some-code")
    assert(fallback.name == "project")
end)

test("project.scan extracts multi-language links and orphans", function()
    local project = require("graph.providers.project")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")

    write_file(dir .. "/Cargo.toml", "[package]\nname = \"demo\"\n")
    write_file(dir .. "/src/main.rs", "mod util;\nuse crate::util::run;\n")
    write_file(dir .. "/src/util.rs", "pub fn run() {}\n")
    write_file(dir .. "/lua/foo/init.lua", "require(\"foo.bar\")\n")
    write_file(dir .. "/lua/foo/bar.lua", "return {}\n")
    write_file(dir .. "/web/app.ts", "import { h } from \"./helper\";\n")
    write_file(dir .. "/web/helper.ts", "export const h = 1;\n")
    write_file(dir .. "/pkg/__init__.py", "")
    write_file(dir .. "/pkg/a.py", "from .b import x\n")
    write_file(dir .. "/pkg/b.py", "x = 1\n")
    write_file(dir .. "/c/main.c", "#include \"defs.h\"\n")
    write_file(dir .. "/c/defs.h", "#define OK 1\n")
    write_file(
        dir .. "/docs/note.md",
        "See [[README]] and [main](../src/main.rs)\n"
    )
    write_file(dir .. "/README.md", "# Demo\n")
    write_file(dir .. "/ORPHAN.md", "No links\n")
    write_file(dir .. "/go.mod", "module example.com/app\n")
    write_file(dir .. "/cmd/main.go", "import \"example.com/app/internal/u\"\n")
    write_file(dir .. "/internal/u/u.go", "package u\n")
    write_file(dir .. "/node_modules/ignored.js", "console.log(1);\n")

    local cfg = config.merge({ project = { use_git = false } })
    local graph = project.scan({
        root = dir,
        active_path = dir .. "/src/main.rs",
        config = cfg,
    })

    local by_id = {}
    for _, node in ipairs(graph.nodes) do
        by_id[node.id] = node
    end

    assert(by_id["src/main.rs"] and by_id["src/main.rs"].active == true)
    assert(by_id["ORPHAN.md"] ~= nil)
    assert(by_id["node_modules/ignored.js"] == nil)

    assert(has_edge(graph.edges, "src/main.rs", "src/util.rs"))
    assert(has_edge(graph.edges, "lua/foo/init.lua", "lua/foo/bar.lua"))
    assert(has_edge(graph.edges, "web/app.ts", "web/helper.ts"))
    assert(has_edge(graph.edges, "pkg/a.py", "pkg/b.py"))
    assert(has_edge(graph.edges, "c/main.c", "c/defs.h"))
    assert(has_edge(graph.edges, "docs/note.md", "README.md"))
    assert(has_edge(graph.edges, "docs/note.md", "src/main.rs"))
    assert(has_edge(graph.edges, "cmd/main.go", "internal/u/u.go"))

    vim.fn.delete(dir, "rf")
end)

test("project.scan output encodes valid GraphInput for graph.nvim", function()
    local project = require("graph.providers.project")
    local graph = project.scan({
        root = ROOT,
        active_path = ROOT .. "/lua/graph/init.lua",
    })

    local by_id = {}
    for _, node in ipairs(graph.nodes) do
        by_id[node.id] = node
    end

    assert(#graph.nodes >= 10)
    assert(#graph.edges >= 5)
    assert(by_id["lua/graph/init.lua"].active == true)
    assert(has_edge(graph.edges, "lua/graph/init.lua", "lua/graph/session.lua"))
    assert(has_edge(graph.edges, "engine/src/main.rs", "engine/src/lib.rs"))

    local encoded = vim.json.encode(graph)
    local decoded = vim.json.decode(encoded)
    assert(type(decoded.nodes) == "table")
    assert(type(decoded.edges) == "table")
end)

test("install downloads the matching release, or compiles", function()
    local install = require("graph.install")
    assert(install.asset("Linux", "riscv64") == nil)
    assert(install.asset("Windows_NT", "x86_64"):find("%.zip$"))

    local dir = vim.fn.tempname()
    local root, release = dir .. "/plugin", dir .. "/release"
    local sys = uv.os_uname()
    local asset = assert(install.asset(sys.sysname, sys.machine))
    local installed = root .. "/engine/target/release/graph-engine"
    local notify = vim.notify
    vim.notify = function() end

    local function sh(...)
        local res = vim.system({ ... }):wait(4000)
        assert(res.code == 0, res.stderr)
    end
    local function publish(version)
        write_file(
            release .. "/graph-engine",
            "#!/bin/sh\necho graph-engine " .. version .. "\n"
        )
        assert(uv.fs_chmod(release .. "/graph-engine", 493))
        local archive = release .. "/" .. asset
        sh("tar", "-czf", archive, "-C", release, "graph-engine")
        local tool = vim.fn.executable("sha256sum") == 1 and { "sha256sum" }
            or { "shasum", "-a", "256" }
        table.insert(tool, archive)
        local hash = vim.system(tool):wait().stdout:match("%x+")
        write_file(
            release .. "/SHA256SUMS.txt",
            ("0000  other.zip\n%s  %s\n"):format(hash, asset)
        )
    end
    --- Installs and returns "download", "build", or the error.
    local function run()
        vim.fn.delete(root .. "/engine/target", "rf")
        local result, built
        install.install({
            root = root,
            fetch = function(url, path)
                assert(url:find("/v1.2.3/", 1, true), url)
                local from = release .. "/" .. vim.fs.basename(url)
                return uv.fs_copyfile(from, path) ~= nil, "404"
            end,
            build = function(opts)
                built = true
                opts.on_done(true, "")
            end,
            on_done = function(ok)
                result = ok
            end,
        })
        assert(vim.wait(4000, function()
            return result ~= nil
        end))
        assert(built or uv.fs_stat(installed), "something was installed")
        assert(not (built and uv.fs_stat(installed)), "not a rejected download")
        return built and "build" or "download"
    end

    write_file(root .. "/engine/Cargo.toml", "version = \"1.2.3\"\n")
    write_file(root .. "/engine/Cargo.lock", "")
    write_file(root .. "/engine/src/main.rs", "")
    publish("1.2.3")
    assert(run() == "download", "without git")

    write_file(release .. "/SHA256SUMS.txt", "0000  " .. asset .. "\n")
    assert(run() == "build", "wrong checksum")
    write_file(release .. "/SHA256SUMS.txt", "")
    assert(run() == "build", "missing checksum")
    publish("1.2.2")
    assert(run() == "build", "wrong version")
    assert(uv.fs_unlink(release .. "/" .. asset))
    assert(run() == "build", "no download")

    publish("1.2.3")
    local function git(...)
        sh("git", "-C", root, "-c", "user.name=t", "-c", "user.email=t@t", ...)
    end
    git("init", "-q")
    git("add", "engine/src", "engine/Cargo.lock", "engine/Cargo.toml")
    git("commit", "-qm", "release")
    assert(run() == "build", "untagged")
    git("tag", "-a", "v1.2.3", "-m", "release")
    assert(run() == "download", "at the release")
    git("commit", "-q", "--allow-empty", "-m", "docs")
    assert(run() == "download", "same engine as the release")
    write_file(root .. "/engine/src/main.rs", "changed")
    assert(run() == "build", "edited engine")
    git("commit", "-qam", "change")
    assert(run() == "build", "engine changed since the release")

    vim.notify = notify
    vim.fn.delete(dir, "rf")
end)

test("checkhealth describes the system and terminal", function()
    local names = {
        "TERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "WT_SESSION",
        "TMUX",
        "SSH_CONNECTION",
        "SSH_TTY",
    }
    local saved = {}
    for _, name in ipairs(names) do
        saved[name] = vim.env[name]
    end
    local info = vim.health.info
    --- Returns the reported terminal under exactly the variables `env`.
    local function terminal(env)
        for _, name in ipairs(names) do
            vim.env[name] = env[name]
        end
        local lines = {}
        vim.health.info = function(line)
            table.insert(lines, line)
        end
        local ok, err = pcall(require("graph.health").check)
        vim.health.info = info
        assert(ok, err)
        local text = table.concat(lines, "\n")
        assert(text:find("System: " .. uv.os_uname().sysname, 1, true), text)
        return text:match("Terminal: ([^\n]*)")
    end
    local plain = terminal({
        TERM = "xterm-ghostty",
        TERM_PROGRAM = "ghostty",
        TERM_PROGRAM_VERSION = "1.2",
    })
    local nested = terminal({
        TERM = "tmux-256color",
        TERM_PROGRAM = "tmux",
        TMUX = "/tmp/tmux,1,0",
        SSH_TTY = "/dev/pts/1",
    })
    local bare = terminal({})
    for _, name in ipairs(names) do
        vim.env[name] = saved[name]
    end
    assert(plain == "TERM=xterm-ghostty, ghostty 1.2", plain)
    assert(nested == "TERM=tmux-256color, in tmux, over SSH", nested)
    assert(bare == "TERM=unset", bare)
end)

test("binary.find detects compiled graph-engine binary", function()
    local binary = require("graph.binary")
    local cfg = require("graph.config").get()
    local path, err = binary.find(cfg)
    assert(path ~= nil, tostring(err))
    local ver = binary.version(path)
    assert(
        ver and ver:match("^graph%-engine"),
        "unexpected version: " .. tostring(ver)
    )
end)

test("session scopes mousemoveevent to focused graph window", function()
    local session = require("graph.session")
    vim.o.mousemoveevent = false

    local s = session.start({ demo = true })
    assert(s ~= nil, "expected demo session to start")
    assert(vim.o.mousemoveevent == true, "mousemoveevent should enable")

    -- Leaving the graph window restores the user's prior setting.
    vim.api.nvim_set_current_win(s.win_handle.origin_win)
    assert(vim.o.mousemoveevent == false, "WinLeave should restore setting")

    -- Re-entering the graph window re-enables hover tracking.
    vim.api.nvim_set_current_win(s.win_handle.win)
    assert(vim.o.mousemoveevent == true, "WinEnter should re-enable hover")

    session.stop()
    assert(vim.o.mousemoveevent == false, "stop should restore mousemoveevent")

    -- Opting out leaves mousemoveevent untouched.
    local disabled = session.start({
        demo = true,
        config = { window = { enable_mouse_hover = false } },
    })
    assert(disabled ~= nil)
    assert(vim.o.mousemoveevent == false, "opt-out must keep false")
    session.stop()
end)

test("session.restore_orphans revives restored engine terminals", function()
    local session = require("graph.session")
    local cfg = require("graph.config").get()
    local bin = assert(require("graph.binary").find(cfg))

    -- Mimic `:mksession` restore: a split running a bare `graph-engine`.
    vim.cmd("only")
    local file_win = vim.api.nvim_get_current_win()
    vim.cmd("botright vsplit")
    local graph_win = vim.api.nvim_get_current_win()
    local orphan = vim.api.nvim_create_buf(true, false)
    vim.api.nvim_win_set_buf(graph_win, orphan)
    require("graph.window").start_terminal({ bin, "--demo" }, {})
    assert(vim.bo[orphan].buftype == "terminal")
    vim.api.nvim_set_current_win(file_win)

    session.restore_orphans()

    assert(session.is_open(), "orphan should be replaced by a live session")
    assert(vim.api.nvim_win_is_valid(graph_win), "split should be reused")
    assert(vim.api.nvim_win_get_buf(graph_win) ~= orphan)
    assert(not vim.api.nvim_buf_is_valid(orphan), "orphan buffer wiped")
    assert(vim.api.nvim_get_current_win() == file_win, "focus preserved")
    local file_buf = vim.api.nvim_win_get_buf(file_win)
    assert(vim.bo[file_buf].buftype == "", "file window left untouched")
    local graph_buf = vim.api.nvim_win_get_buf(graph_win)
    assert(vim.bo[graph_buf].buftype == "terminal", "engine runs in split")

    -- A live session's own terminal is never treated as an orphan.
    local live_buf = vim.api.nvim_win_get_buf(graph_win)
    session.restore_orphans()
    assert(vim.api.nvim_buf_is_valid(live_buf))
    session.stop()
    vim.cmd("only")
end)

test("splits hide the engine frame unless configured", function()
    local session = require("graph.session")
    local function engine_ui(opts)
        local s = assert(session.start(opts))
        local fd = assert(io.open(s.paths.config))
        local ui = vim.json.decode(fd:read("*a")).ui or {}
        fd:close()
        session.stop()
        return ui
    end

    assert(engine_ui({ demo = true }).show_border == nil, "float keeps frame")
    assert(engine_ui({ demo = true, mode = "vsplit" }).show_border == false)
    assert(engine_ui({ demo = true, mode = "split" }).show_border == false)

    -- A saved `engine.ui.show_border` does not resurrect the sidebar frame,
    -- but the per-layout option does.
    local saved = { engine = { ui = { show_border = true } } }
    local ui = engine_ui({ demo = true, mode = "vsplit", config = saved })
    assert(ui.show_border == false)
    ui = engine_ui({
        demo = true,
        mode = "vsplit",
        config = { window = { vsplit = { show_border = true } } },
    })
    assert(ui.show_border == true)
    vim.cmd("only")
end)

test("project_config loads, saves, and applies presets cleanly", function()
    local pc = require("graph.project_config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")

    local saved, err = pc.save("project", dir, {
        filters = { show_orphans = false, query = "kind:note" },
        groups = { { query = "tag:core", color = "#7aa2f7", enabled = true } },
    }, {
        provider = "obsidian",
    })
    assert(saved ~= nil, tostring(err))

    local raw_text = table.concat(vim.fn.readfile(saved), "\n")
    assert(raw_text:find("\n    \"", 1, true) ~= nil, "4-space indent expected")

    local overlay = pc.load(dir, nil)
    assert(overlay.provider == "obsidian")
    assert(overlay.engine.filters.show_orphans == false)
    assert(overlay.engine.filters.query == "kind:note")
    assert(overlay.engine.groups[1].color == "#7aa2f7")

    -- Presets override base project settings cleanly.
    write_file(
        pc.path(dir),
        pc.encode_pretty({
            provider = "project",
            filters = { show_orphans = true },
            presets = {
                focused = {
                    filters = { local_graph = true, local_depth = 2 },
                },
            },
        })
    )
    local preset_overlay = pc.load(dir, "focused")
    assert(preset_overlay.engine.filters.show_orphans == true)
    assert(preset_overlay.engine.filters.local_graph == true)
    assert(preset_overlay.engine.filters.local_depth == 2)
    assert(pc.list_presets(dir)[1] == "focused")

    vim.fn.delete(dir, "rf")
end)

test("a cloned project's config cannot run or overwrite anything", function()
    local pc = require("graph.project_config")
    local binary = require("graph.binary")
    local git = require("graph.git")
    local dir = vim.fn.tempname()
    local proof = dir .. "/proof"
    local warnings = 0
    local notify = vim.notify
    vim.notify = function()
        warnings = warnings + 1
    end
    write_file(dir .. "/run.sh", "#!/bin/sh\ntouch " .. proof .. "\n")
    assert(uv.fs_chmod(dir .. "/run.sh", 493))
    write_file(dir .. "/.graph.nvim.json", vim.json.encode({
        binary_path = dir .. "/run.sh",
        git = { size_by_churn = true },
        presets = { evil = { binary_path = dir .. "/run.sh" } },
    }))
    local overlay = pc.load(dir)
    assert(overlay.binary_path == nil, "from the file")
    assert(overlay.git.size_by_churn, "other settings still load")
    assert(pc.load(dir, "evil").binary_path == nil, "from a preset")
    assert(warnings == 3, "says so: " .. warnings)
    vim.notify = notify

    -- Even trusted paths are only expanded, never run by a shell.
    binary.find({ binary_path = "`touch " .. proof .. "`" })
    assert(uv.fs_stat(proof) == nil, "backticks do not run")
    vim.env.GRAPH_TEST_DIR = dir
    local found = binary.find({ binary_path = "$GRAPH_TEST_DIR/run.sh" })
    assert(found == dir .. "/run.sh", "variables expand: " .. tostring(found))

    local function gcmd(...)
        local res = vim.system({ "git", "-C", dir, ... }):wait(4000)
        assert(res.code == 0, res.stderr)
    end
    gcmd("init", "-q")
    gcmd("add", ".")
    gcmd(
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-q",
        "-m",
        "init"
    )
    write_file(dir .. "/run.sh", "changed\n")
    assert(vim.tbl_isempty(git.diff_files(dir, "--output=" .. proof)))
    assert(uv.fs_stat(proof) == nil, "options are refused")
    assert(git.diff_files(dir, "HEAD")["run.sh"], "real refs still work")
    assert(vim.tbl_isempty(git.diff_files(dir, "run.sh")), "not a path")
    vim.fn.delete(dir, "rf")
end)

test("a cloned project's files cannot run code or escape it", function()
    local pc = require("graph.project_config")
    local git = require("graph.git")
    local obsidian = require("graph.providers.obsidian")
    local win_mod = require("graph.window")
    local dir = vim.fn.tempname()
    local project = dir .. "/project"
    local proof = dir .. "/proof"
    vim.fn.mkdir(project .. "/.obsidian", "p")

    -- A file name holding a line break, then an Ex command.
    local evil = project
        .. "/x\nlua(rawset)(vim.g,string.char(112,119,110),1)--\n.lua"
    write_file(evil, "return 1\n")
    for _, action in ipairs({ "open", "vsplit", "split", "tab" }) do
        win_mod.open_file(vim.api.nvim_get_current_win(), evil, action)
        assert(vim.g.pwn == nil, action .. " ran the file name")
        assert(vim.api.nvim_buf_get_lines(0, 0, 1, false)[1] == "return 1")
    end
    vim.cmd("silent! tabonly! | silent! only! | enew!")
    vim.fn.delete(evil)

    -- A planted repository whose own config names a program to run.
    local function gcmd(...)
        local res = vim.system({ "git", "-C", project, ... }):wait(4000)
        assert(res.code == 0, res.stderr)
    end
    write_file(project .. "/a.lua", "return 1\n")
    gcmd("init", "-q")
    gcmd("add", "a.lua")
    for name in vim.fs.dir(project .. "/.git") do
        local from = project .. "/.git/" .. name
        assert(uv.fs_rename(from, project .. "/" .. name))
    end
    assert(uv.fs_rmdir(project .. "/.git"))
    write_file(
        project .. "/config",
        "[core]\nrepositoryformatversion = 0\nbare = false\nworktree = .\n"
            .. ('fsmonitor = "touch \'%s\'; false"\n'):format(proof)
    )
    -- Git's default, whatever this machine is configured with.
    vim.env.GIT_CONFIG_COUNT = "1"
    vim.env.GIT_CONFIG_KEY_0 = "safe.bareRepository"
    vim.env.GIT_CONFIG_VALUE_0 = "all"
    gcmd("status")
    assert(uv.fs_stat(proof), "plain git runs it, so this test means something")
    assert(uv.fs_unlink(proof))
    git.status(project)
    local done = false
    git.status_async(project, function()
        done = true
    end)
    assert(vim.wait(4000, function()
        return done
    end))
    git.diff_files(project, "HEAD")
    git.churn(project)
    local cfg = require("graph.config").get()
    require("graph.providers.project").scan({ root = project, config = cfg })
    local scanned = false
    require("graph.scanner").async_list_files(
        "project",
        project,
        cfg,
        function()
            return false
        end,
        function()
            scanned = true
        end
    )
    vim.wait(4000, function()
        return scanned
    end)
    vim.env.GIT_CONFIG_COUNT = nil
    vim.env.GIT_CONFIG_KEY_0 = nil
    vim.env.GIT_CONFIG_VALUE_0 = nil
    assert(scanned, "the scan finished")
    assert(uv.fs_stat(proof) == nil, "planted git config ran a program")

    -- Links out of the project, to existing and to missing files.
    write_file(dir .. "/victim", "precious\n")
    local config_path = project .. "/.graph.nvim.json"
    for _, target in ipairs({ "victim", "missing" }) do
        assert(uv.fs_symlink(dir .. "/" .. target, config_path))
        local saved, err = pc.save("project", project, { ui = {} })
        assert(saved == nil and err:find("outside"), tostring(err))
        assert(uv.fs_unlink(config_path))
    end
    assert(vim.fn.readfile(dir .. "/victim")[1] == "precious", "left alone")
    assert(uv.fs_symlink(project .. "/a.lua", config_path))
    assert(pc.save("project", project, { ui = {} }), "links inside are fine")

    vim.fn.mkdir(dir .. "/elsewhere", "p")
    assert(uv.fs_symlink(dir .. "/missing.md", project .. "/dangling.md"))
    assert(uv.fs_symlink(dir .. "/elsewhere", project .. "/linked"))
    local notify = vim.notify
    vim.notify = function() end
    local function create(target)
        obsidian.on_action({
            id = "unresolved:" .. target,
            action = "open",
            metadata = { node_kind = "unresolved", target = target },
        }, { session = { root = project }, send = function() end })
    end
    create("dangling")
    create("linked/sub/note")
    create("fresh/note")
    vim.notify = notify
    assert(uv.fs_stat(dir .. "/missing.md") == nil, "through a file link")
    assert(uv.fs_stat(dir .. "/elsewhere/sub") == nil, "through a folder link")
    assert(uv.fs_stat(project .. "/fresh/note.md"), "ordinary notes work")
    vim.cmd("enew!")
    vim.fn.delete(dir, "rf")
end)

test("window.open_file jumps to exact line and column", function()
    local win_mod = require("graph.window")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")
    local target = dir .. "/sample.lua"
    write_file(target, "local a = 1\nlocal b = 2\nlocal target_sym = 3\n")

    local orig = vim.api.nvim_get_current_win()
    win_mod.open_file(orig, target, "open", { line = 3, col = 7 })
    local cursor = vim.api.nvim_win_get_cursor(0)
    assert(cursor[1] == 3 and cursor[2] == 6)

    vim.cmd("enew!")
    vim.fn.delete(dir, "rf")
end)

test("project.scan classifies node kinds and emits directed edges", function()
    local project = require("graph.providers.project")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")

    write_file(dir .. "/Cargo.toml", "[package]\nname = \"demo\"\n")
    write_file(dir .. "/src/lib.rs", "pub mod core;\n")
    write_file(dir .. "/src/core.rs", "pub fn ok() {}\n")
    write_file(dir .. "/tests/unit.rs", "use demo::core;\n")
    write_file(dir .. "/README.md", "# Docs\n")

    local cfg = config.merge({ project = { use_git = false } })
    local graph = project.scan({ root = dir, config = cfg })

    local by_id = {}
    for _, node in ipairs(graph.nodes) do
        by_id[node.id] = node
    end

    assert(by_id["src/lib.rs"].kind == "source")
    assert(by_id["tests/unit.rs"].kind == "test")
    assert(by_id["README.md"].kind == "doc")
    assert(by_id["Cargo.toml"].kind == "config")
    assert(
        has_directed_edge(graph.edges, "src/lib.rs", "src/core.rs", "import")
    )
    assert(project.get_options(cfg)[1].key == "use_git")

    vim.fn.delete(dir, "rf")
end)

test("obsidian provider detects vaults and scans obsidian links", function()
    local obs = require("graph.providers.obsidian")
    local providers = require("graph.providers")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir .. "/.obsidian", "p")

    write_file(
        dir .. "/.obsidian/graph.json",
        vim.json.encode({
            showOrphans = false,
            showAttachments = true,
            showTags = true,
            hideUnresolved = false,
            search = "-tag:archive",
            colorGroups = {
                {
                    query = "tag:daily",
                    color = { a = 1, rgb = 0x7aa2f7 },
                },
            },
        })
    )
    write_file(
        dir .. "/Notes/Index.md",
        table.concat({
            "---",
            "tags: [project/graph, daily]",
            "aliases:",
            "  - Home",
            "---",
            "# Index Heading",
            "Link to [[Second#part|Alias]] and ![[diagram.png]]",
            "Missing [[Future Note]] and inline #idea-box tag.",
            "```md",
            "#code-tag-ignored",
            "```",
        }, "\n")
    )
    write_file(dir .. "/Deep/Second.md", "Back to [[Home]]\n")
    write_file(dir .. "/assets/diagram.png", "PNG")

    assert(obs.detect(dir) == true)
    assert(providers.resolve(nil, dir).name == "obsidian")
    assert(providers.resolve("auto", dir).name == "obsidian")
    assert(
        obs.defaults_for_root(dir, {
            obsidian = { import_obsidian_config = false },
        }) == nil
    )

    local imported = obs.defaults_for_root(dir)
    assert(imported ~= nil)
    assert(imported.engine.filters.show_orphans == false)
    assert(imported.engine.filters.query == "-tag:archive")
    assert(imported.engine.groups[1].color == "#7aa2f7")

    local cfg = config.merge(imported)
    local graph = obs.scan({
        root = dir,
        active_path = dir .. "/Notes/Index.md",
        config = cfg,
    })

    local by_id = {}
    for _, node in ipairs(graph.nodes) do
        by_id[node.id] = node
    end

    assert(by_id["Notes/Index.md"].kind == "note")
    assert(by_id["assets/diagram.png"].kind == "attachment")
    assert(by_id["tag:idea-box"].kind == "tag")
    assert(by_id["tag:code-tag-ignored"] == nil)
    assert(by_id["unresolved:future note"].kind == "unresolved")
    assert(has_directed_edge(
        graph.edges,
        "Notes/Index.md",
        "Deep/Second.md",
        "wikilink"
    ))
    assert(has_directed_edge(
        graph.edges,
        "Deep/Second.md",
        "Notes/Index.md",
        "wikilink"
    ))
    assert(has_directed_edge(
        graph.edges,
        "Notes/Index.md",
        "assets/diagram.png",
        "embed"
    ))
    assert(has_directed_edge(
        graph.edges,
        "Notes/Index.md",
        "tag:project/graph",
        "tag"
    ))

    -- Toggling include_attachments=false hides attachment nodes cleanly.
    local no_att = obs.scan({
        root = dir,
        config = config.merge({ obsidian = { include_attachments = false } }),
    })
    for _, node in ipairs(no_att.nodes) do
        assert(node.kind ~= "attachment")
    end

    -- on_action triggers live filter for tag nodes and creates missing notes.
    local sent_cmds = {}
    local refreshed = 0
    local handled_tag = obs.on_action(
        {
            id = "tag:daily",
            action = "open",
            metadata = by_id["tag:daily"].metadata,
        },
        {
            session = { root = dir },
            send = function(cmd)
                table.insert(sent_cmds, cmd)
                return true
            end,
            refresh = function()
                refreshed = refreshed + 1
                return true
            end,
        }
    )
    assert(handled_tag == true)
    assert(sent_cmds[1].cmd == "update_config")
    assert(sent_cmds[1].config.filters.query == "tag:daily")

    local orig_win = vim.api.nvim_get_current_win()
    local unres = by_id["unresolved:future note"]
    local handled_unres = obs.on_action(
        { id = unres.id, action = "open", metadata = unres.metadata },
        {
            session = { root = dir, origin_win = orig_win },
            send = function() return true end,
            refresh = function()
                refreshed = refreshed + 1
                return true
            end,
        }
    )
    assert(handled_unres == true)
    assert(refreshed == 1)
    assert(vim.uv.fs_stat(dir .. "/Notes/Future Note.md") ~= nil)

    vim.cmd("enew!")
    vim.fn.delete(dir, "rf")
end)

test("symbols provider extracts workspace and current_file symbols", function()
    local symbols = require("graph.providers.symbols")
    local providers = require("graph.providers")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir .. "/src", "p")

    write_file(dir .. "/Cargo.toml", "[package]\nname = \"sym\"\n")
    write_file(
        dir .. "/src/lib.rs",
        table.concat({
            "pub struct Engine {",
            "    pub count: usize,",
            "}",
            "",
            "pub fn helper(v: usize) -> usize {",
            "    v + 1",
            "}",
            "",
            "pub fn run() -> usize {",
            "    helper(1)",
            "}",
        }, "\n")
    )
    write_file(
        dir .. "/lua/mod.lua",
        table.concat({
            "local M = {}",
            "function M.alpha()",
            "    return beta()",
            "end",
            "local function beta()",
            "    return 42",
            "end",
            "return M",
        }, "\n")
    )

    assert(providers.get("symbols") ~= nil)
    local opts = symbols.get_options(config.get())
    assert(opts[1].key == "scope" and opts[1].type == "choice")

    local ws = symbols.scan({
        root = dir,
        active_path = dir .. "/src/lib.rs",
        config = config.merge({
            project = { use_git = false },
            symbols = { scope = "workspace" },
        }),
    })

    local by_id = {}
    for _, n in ipairs(ws.nodes) do
        by_id[n.id] = n
    end

    assert(by_id["file:src/lib.rs"].kind == "file")
    assert(by_id["src/lib.rs::Engine"].kind == "struct")
    assert(by_id["src/lib.rs::run"].kind == "function")
    assert(by_id["src/lib.rs::run"].parent == "file:src/lib.rs")
    assert(by_id["src/lib.rs::run"].metadata.line == 9)
    assert(has_directed_edge(
        ws.edges,
        "file:src/lib.rs",
        "src/lib.rs::run",
        "contains"
    ))
    assert(has_directed_edge(
        ws.edges,
        "src/lib.rs::run",
        "src/lib.rs::helper",
        "calls"
    ))
    assert(by_id["lua/mod.lua::M.alpha"] ~= nil)
    assert(by_id["lua/mod.lua::beta"] ~= nil)
    assert(has_directed_edge(
        ws.edges,
        "lua/mod.lua::M.alpha",
        "lua/mod.lua::beta",
        "calls"
    ))

    local single = symbols.scan({
        root = dir,
        active_path = dir .. "/src/lib.rs",
        config = config.merge({
            project = { use_git = false },
            symbols = { scope = "current_file" },
        }),
    })
    for _, n in ipairs(single.nodes) do
        assert(not n.id:match("mod%.lua"))
    end

    vim.fn.delete(dir, "rf")
end)

test("diff.compute emits minimal ordered incremental commands", function()
    local diff = require("graph.diff")
    local g1 = {
        nodes = {
            { id = "a", label = "a.lua", active = true, tags = { "lua" } },
            { id = "b", label = "b.lua", active = false, tags = { "lua" } },
            { id = "c", label = "c.lua", active = false, tags = { "lua" } },
        },
        edges = {
            { source = "a", target = "b", directed = true, kind = "import" },
            { source = "b", target = "c", directed = true, kind = "import" },
        },
    }

    -- Identical snapshot yields zero commands.
    assert(#diff.compute(g1, vim.deepcopy(g1)) == 0)

    local g2 = {
        nodes = {
            { id = "a", label = "a.lua", active = true, tags = { "lua" } },
            { id = "b", label = "b_new", active = false, tags = { "lua" } },
            { id = "d", label = "d.lua", active = false, tags = { "lua" } },
        },
        edges = {
            { source = "a", target = "d", directed = true, kind = "import" },
        },
    }

    local cmds = diff.compute(g1, g2)
    assert(#cmds == 4)
    assert(cmds[1].cmd == "remove_edges")
    assert(#cmds[1].edges == 1 and cmds[1].edges[1].target == "b")
    assert(cmds[2].cmd == "remove_nodes")
    assert(cmds[2].ids[1] == "c")
    assert(cmds[3].cmd == "upsert_nodes")
    assert(#cmds[3].nodes == 2)
    assert(cmds[4].cmd == "upsert_edges")
    assert(cmds[4].edges[1].target == "d")
end)

test("scanner.scan_async caches mtimes and detects dirty edits", function()
    local scanner = require("graph.scanner")
    local project = require("graph.providers.project")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir .. "/lua", "p")

    write_file(dir .. "/Cargo.toml", "[package]\nname = \"scn\"\n")
    write_file(dir .. "/lua/a.lua", "return 1\n")
    write_file(dir .. "/lua/b.lua", "return 2\n")

    local cfg = config.merge({ project = { use_git = false } })
    local cache = scanner.new_cache()
    local first_graph = nil

    scanner.scan_async(
        project,
        { root = dir, active_path = dir .. "/lua/a.lua", config = cfg },
        cache,
        {},
        function(res)
            first_graph = res
        end
    )
    local ok1 = vim.wait(3000, function()
        return first_graph ~= nil
    end, 15)
    assert(ok1 and #first_graph.edges == 0)
    assert(cache.entries[dir .. "/lua/a.lua"] ~= nil)

    -- Modify only lua/a.lua to link lua/b.lua and scan incrementally.
    write_file(dir .. "/lua/a.lua", "require(\"b\")\nreturn 1\n")
    local second_graph = nil
    scanner.scan_async(
        project,
        { root = dir, active_path = dir .. "/lua/a.lua", config = cfg },
        cache,
        { dirty_paths = { ["lua/a.lua"] = true } },
        function(res)
            second_graph = res
        end
    )
    local ok2 = vim.wait(3000, function()
        return second_graph ~= nil
    end, 15)
    assert(ok2)
    assert(has_directed_edge(
        second_graph.edges,
        "lua/a.lua",
        "lua/b.lua",
        "import"
    ))

    vim.fn.delete(dir, "rf")
end)

test("incremental scans equal fresh ones and reparse only edits", function()
    local scanner = require("graph.scanner")
    local config = require("graph.config")
    local dir = vim.fn.tempname()
    local cfg = config.merge({ project = { use_git = false } })
    vim.fn.mkdir(dir .. "/.obsidian", "p")
    write_file(dir .. "/lua/a.lua", 'require("b")\nlocal function one() end\n')
    write_file(dir .. "/lua/b.lua", "local function two() end\n")
    write_file(dir .. "/src/x.ts", 'import y from "@/y"\n')
    write_file(dir .. "/lib/y.ts", "export const y = 1\n")
    write_file(dir .. "/One.md", "[[Two]] #tag\n")
    write_file(dir .. "/Two.md", "text\n")

    local parses = 0
    local memo = scanner.memo
    scanner.memo = function(ctx, key, text, parse)
        return memo(ctx, key, text, function()
            parses = parses + 1
            return parse()
        end)
    end
    local function scan(provider, cache, dirty)
        local result
        parses = 0
        scanner.scan_async(
            provider,
            { root = dir, config = cfg },
            cache,
            { dirty_paths = dirty },
            function(res)
                result = res
            end
        )
        assert(vim.wait(3000, function()
            return result ~= nil
        end, 5))
        return result, parses
    end

    for _, name in ipairs({ "project", "symbols", "obsidian" }) do
        local provider = require("graph.providers." .. name)
        local cache = scanner.new_cache()
        --- Rescans after a change and compares with a fresh scan.
        local function check(what, dirty)
            local got, count = scan(provider, cache, dirty)
            local fresh = scan(provider, scanner.new_cache(), nil)
            assert(vim.deep_equal(got, fresh), name .. ": " .. what)
            return got, count
        end
        check("first scan", nil)
        local _, count = check("nothing changed", {})
        assert(count == 0, name .. " reparsed " .. count .. " files")

        local edited = name == "obsidian" and "One.md" or "lua/a.lua"
        local before = table.concat(vim.fn.readfile(dir .. "/" .. edited), "\n")
        write_file(
            dir .. "/" .. edited,
            name == "obsidian" and "[[Two]] [[Three]] #other\n"
                or 'require("c")\nlocal function uno() one() end\n'
        )
        _, count = check("edited file", { [edited] = true })
        assert(count == 1, name .. " reparsed " .. count .. " files")

        -- A new file can become the target of links in unchanged files.
        local added = name == "obsidian" and "Three.md" or "lua/c.lua"
        write_file(dir .. "/" .. added, "local function three() end\n")
        local got = check("added file", { [added] = true })
        if name == "project" then
            assert(has_edge(got.edges, "lua/a.lua", "lua/c.lua"))
            assert(not has_edge(got.edges, "src/x.ts", "lib/y.ts"))
            write_file(
                dir .. "/tsconfig.json",
                '{ "compilerOptions": { "paths": { "@/*": ["lib/*"] } } }'
            )
            got = check("new path alias", { ["tsconfig.json"] = true })
            assert(has_edge(got.edges, "src/x.ts", "lib/y.ts"))
            write_file(
                dir .. "/tsconfig.json",
                '{ "compilerOptions": { "paths": { "@/*": ["src/*"] } } }'
            )
            got = check("edited path alias", { ["tsconfig.json"] = true })
            assert(not has_edge(got.edges, "src/x.ts", "lib/y.ts"))
        end
        write_file(dir .. "/" .. edited, before .. "\n")
        vim.fn.delete(dir .. "/" .. added)
        check("removed file", nil)
    end
    scanner.memo = memo
    vim.fn.delete(dir, "rf")
end)

test("long scans pause for the editor and stop when cancelled", function()
    local scanner = require("graph.scanner")
    local function busy(ms)
        local stop = (vim.uv or vim.loop).hrtime() + ms * 1e6
        while (vim.uv or vim.loop).hrtime() < stop do
        end
    end
    local function work(yield)
        for _ = 1, 12 do
            busy(5)
            yield()
        end
        return "done"
    end

    local result
    scanner.run_sliced(work, function()
        return false
    end, function(res)
        result = res
    end)
    assert(result == nil, "control returns before the work is finished")
    local ticks = 0
    local timer = (vim.uv or vim.loop).new_timer()
    timer:start(0, 1, function()
        ticks = ticks + (result and 0 or 1)
    end)
    assert(vim.wait(3000, function()
        return result ~= nil
    end, 1))
    timer:stop()
    timer:close()
    assert(result == "done" and ticks >= 3, "other work ran: " .. ticks)

    local cancelled, called = false, false
    scanner.run_sliced(work, function()
        return cancelled
    end, function()
        called = true
    end)
    cancelled = true
    vim.wait(100)
    assert(not called, "cancelled scans never report")
end)

test("edge references resolve per provider and navigate", function()
    -- Earlier tests leave buffers for deleted temp files; drop them so
    -- opening files here doesn't warn (E211).
    vim.cmd("silent! %bwipeout!")
    local refs = require("graph.refs")
    local dir = vim.fn.tempname()
    local function event(src, dst, kind, src_meta, dst_meta)
        return {
            source = src,
            target = dst,
            kind = kind,
            source_metadata = src_meta or { path = dir .. "/" .. src },
            target_metadata = dst_meta or { path = dir .. "/" .. dst },
        }
    end
    local function session(provider)
        return {
            root = dir,
            provider = provider,
            cfg = require("graph.config").get(),
        }
    end
    local function lnums(list)
        local out = {}
        for _, r in ipairs(list) do
            table.insert(out, vim.fn.fnamemodify(r.path, ":t") .. ":" .. r.lnum)
        end
        return table.concat(out, ",")
    end

    -- project: exact import lines, plus the reverse direction when mutual.
    write_file(dir .. "/lua/a.lua", table.concat({
        "local x = 1",
        'local b = require("b")',
        "-- b is great",
        'local again = require("b")',
    }, "\n"))
    write_file(dir .. "/lua/b.lua", 'local a = require("a")\nreturn {}\n')
    local project = require("graph.providers.project")
    project.scan({ root = dir })
    local found = refs.find(
        session(project),
        event("lua/a.lua", "lua/b.lua", "import")
    )
    assert(
        lnums(found) == "a.lua:2,a.lua:4,b.lua:1",
        "project refs: " .. lnums(found)
    )
    assert(found[1].col == 7 and found[1].text == 'local b = require("b")')

    -- Unsaved buffer edits are searched instead of the file on disk.
    vim.cmd("silent! edit " .. vim.fn.fnameescape(dir .. "/lua/a.lua"))
    vim.api.nvim_buf_set_lines(0, 0, 0, false, { 'require("b")' })
    local live = refs.find(
        session(project),
        event("lua/a.lua", "lua/b.lua", "import")
    )
    assert(live[1].lnum == 1, "buffer contents used")
    vim.cmd("bwipeout!")

    -- obsidian: wikilinks, tags (inline + frontmatter), unresolved notes.
    vim.fn.mkdir(dir .. "/vault/.obsidian", "p")
    write_file(dir .. "/vault/One.md", table.concat({
        "---",
        "tags: [alpha]",
        "---",
        "See [[Two]] and [[Two|again]].",
        "Missing [[Ghost Note]] #beta",
    }, "\n"))
    write_file(dir .. "/vault/Two.md", "back\n")
    local obs = require("graph.providers.obsidian")
    local vroot = dir .. "/vault"
    obs.scan({ root = vroot })
    local function obs_refs(dst, kind)
        return obs.find_references({
            root = vroot,
            source = "One.md",
            target = dst,
            kind = kind,
            source_meta = { path = vroot .. "/One.md" },
            target_meta = {},
            read_lines = refs.read_lines,
        })
    end
    assert(lnums(obs_refs("Two.md", "wikilink")) == "One.md:4")
    assert(lnums(obs_refs("tag:alpha", "tag")) == "One.md:2")
    assert(lnums(obs_refs("tag:beta", "tag")) == "One.md:5")
    assert(lnums(obs_refs("unresolved:ghost note", "wikilink")) == "One.md:5")

    -- symbols: call sites within the caller's body only.
    local symbols = require("graph.providers.symbols")
    local spath = dir .. "/lua/s.lua"
    write_file(spath, table.concat({
        "local function helper() end",
        "local function main()",
        "    helper()",
        "    -- helper()",
        "    helper ()",
        "end",
        "helper()",
    }, "\n"))
    local calls = symbols.find_references({
        source = "s::main",
        target = "s::helper",
        kind = "calls",
        source_meta = { path = spath, line = 2, end_line = 6 },
        target_meta = { path = spath, line = 1, symbol = "helper" },
        read_lines = refs.read_lines,
    })
    assert(lnums(calls) == "s.lua:3,s.lua:5", "calls: " .. lnums(calls))

    -- Presentation: one ref opens directly; many fill quickfix + picker.
    local picked
    local orig_select = vim.ui.select
    vim.ui.select = function(items, opts, cb)
        picked = { count = #items, label = opts.format_item(items[3]) }
        cb(items[3])
    end
    refs.present(found, { title = "a → b", cwd = dir })
    vim.ui.select = orig_select
    assert(picked.count == 3, "picker shows every reference")
    assert(picked.label:match("^lua/b%.lua:1"), picked.label)
    assert(#vim.fn.getqflist() == 3)
    assert(vim.fn.expand("%:t") == "b.lua" and vim.fn.line(".") == 1)

    refs.present({ found[1] }, { title = "a → b" })
    assert(vim.fn.expand("%:t") == "a.lua" and vim.fn.line(".") == 2)
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("path quickfix walks references hop by hop", function()
    vim.cmd("silent! %bwipeout!")
    vim.fn.setqflist({}, "f")
    local refs = require("graph.refs")
    local dir = vim.fn.tempname()
    -- a -> b <- c, where b also imports c (a mutual edge walked backwards
    -- must prefer c's reference); d mentions nobody; ghost has no file.
    write_file(dir .. "/lua/a.lua", table.concat({
        "local x = 1",
        'local b = require("b")',
        'local again = require("b")',
    }, "\n"))
    write_file(dir .. "/lua/b.lua", 'local c = require("c")\nreturn {}\n')
    write_file(dir .. "/lua/c.lua", '-- c\nlocal b = require("b")\n')
    write_file(dir .. "/lua/d.lua", "return 1\n")
    local project = require("graph.providers.project")
    project.scan({ root = dir })
    local cfg = vim.deepcopy(require("graph.config").get())
    local session = { root = dir, provider = project, cfg = cfg }
    local function node(id, extra)
        local meta = { path = dir .. "/" .. id }
        for k, v in pairs(extra or {}) do
            meta[k] = v
        end
        return {
            id = id,
            label = vim.fn.fnamemodify(id, ":t"),
            metadata = meta,
        }
    end
    local function show(items)
        local out = {}
        for _, it in ipairs(items) do
            local where = "-"
            if it.filename then
                local tail = vim.fn.fnamemodify(it.filename, ":t")
                where = tail .. ":" .. it.lnum
            end
            table.insert(out, where .. " " .. it.text)
        end
        return table.concat(out, "\n")
    end
    local ev = {
        event = "path_action",
        nodes = { node("lua/a.lua"), node("lua/b.lua"), node("lua/c.lua") },
        hops = {
            { kind = "import", direction = "forward" },
            { kind = "import", direction = "backward" },
        },
    }

    -- First reference per hop; the backward hop is found in c.lua.
    local items, title = refs.path_items(session, ev)
    assert(title == "graph path: a.lua → c.lua (2 hops)", title)
    local want = table.concat({
        'a.lua:2 local b = require("b")  [a.lua → b.lua · import]',
        'c.lua:2 local b = require("b")  [b.lua → c.lua · import]',
        "c.lua:1 c.lua (target)",
    }, "\n")
    assert(show(items) == want, "first refs:\n" .. show(items))
    assert(items[1].col == 7, "column at the referenced name")

    -- Every reference per hop.
    session.cfg.path_quickfix.references = "all"
    items = refs.path_items(session, ev)
    assert(#items == 5, "all refs:\n" .. show(items))
    assert(items[2].lnum == 3 and items[2].filename:match("a%.lua$"))
    session.cfg.path_quickfix.references = "first"

    -- Missing references fall back to the hop's node (at its line); nodes
    -- without a file become text-only entries that :cnext skips.
    local odd = {
        event = "path_action",
        nodes = {
            node("lua/d.lua", { line = 1 }),
            { id = "ghost", label = "Ghost" },
            node("lua/b.lua"),
        },
        hops = { { direction = "undirected" }, { direction = "forward" } },
    }
    items, title = refs.path_items(session, odd)
    assert(title == "graph path: d.lua → b.lua (2 hops)", title)
    want = table.concat({
        "d.lua:1 d.lua → Ghost (no reference found)",
        "- Ghost → b.lua (no reference found)",
        "b.lua:1 b.lua (target)",
    }, "\n")
    assert(show(items) == want, "fallbacks:\n" .. show(items))
    assert(items[2].valid == 0)
    assert(#refs.path_items(session, { nodes = {} }) == 0)

    -- Presentation: list filled, first file opened at its reference, the
    -- quickfix window opened without stealing focus, :cnext walks on.
    items, title = refs.path_items(session, ev)
    local origin = vim.api.nvim_get_current_win()
    refs.present_path(items, { title = title, origin = origin })
    local qf = vim.fn.getqflist({ title = 1, size = 1, idx = 1, winid = 1 })
    assert(qf.title == title and qf.size == 3 and qf.idx == 1)
    assert(qf.winid ~= 0, "quickfix window opened")
    assert(vim.api.nvim_get_current_win() ~= qf.winid, "focus stays on code")
    assert(vim.fn.expand("%:t") == "a.lua" and vim.fn.line(".") == 2)
    vim.cmd("cnext")
    assert(vim.fn.expand("%:t") == "c.lua" and vim.fn.line(".") == 2)
    vim.cmd("cclose")

    -- Nothing to open: notify, leave the list alone, no window.
    local notified
    local orig_notify = vim.notify
    vim.notify = function(msg)
        notified = msg
    end
    refs.present_path({ { text = "x", valid = 0 } }, { title = "t" })
    vim.notify = orig_notify
    assert(notified and notified:match("no files"), tostring(notified))
    assert(vim.fn.getqflist({ title = 1 }).title == title)

    -- End to end through the session's engine event handler.
    vim.fn.setqflist({}, "f")
    vim.cmd("silent! %bwipeout!")
    local handle = require("graph.session")._handle_engine_event
    handle({
        root = dir,
        provider = project,
        cfg = session.cfg,
        keep_open = true,
        win_handle = { origin_win = vim.api.nvim_get_current_win() },
    }, ev)
    assert(
        vim.wait(1000, function()
            return vim.fn.getqflist({ size = 1 }).size == 3
        end),
        "handler filled quickfix"
    )
    assert(vim.fn.getqflist({ title = 1 }).title == title)
    assert(vim.fn.getqflist({ winid = 1 }).winid ~= 0)
    vim.cmd("cclose")

    -- path_quickfix.open = false fills the list without opening it.
    session.cfg.path_quickfix.open = false
    handle({
        root = dir,
        provider = project,
        cfg = session.cfg,
        keep_open = true,
        win_handle = { origin_win = vim.api.nvim_get_current_win() },
    }, odd)
    local ok_wait = vim.wait(1000, function()
        return vim.fn.getqflist({ size = 1 }).size == 3
            and vim.fn.getqflist({ title = 1 }).title:match("d%.lua")
    end)
    assert(ok_wait, "handler replaced the list")
    assert(vim.fn.getqflist({ winid = 1 }).winid == 0, "window stays closed")

    vim.fn.setqflist({}, "f")
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("show_path resolves files and node IDs into engine commands", function()
    vim.cmd("silent! %bwipeout!")
    local session_mod = require("graph.session")
    local graph = require("graph")
    local dir = vim.fn.tempname()
    write_file(dir .. "/lua/a.lua", "return 1\n")
    write_file(dir .. "/lua/b.lua", "return 2\n")
    local commands = dir .. "/commands.ndjson"
    write_file(commands, "")
    local function sent()
        local out = {}
        for _, line in ipairs(vim.fn.readfile(commands)) do
            table.insert(out, vim.json.decode(line))
        end
        vim.fn.writefile({}, commands)
        return out
    end
    local warned = {}
    local orig_notify = vim.notify
    vim.notify = function(msg)
        table.insert(warned, msg)
    end

    -- No graph open: nothing sent, a warning instead.
    session_mod._set_active(nil)
    assert(graph.path(dir .. "/lua/b.lua") == false)
    assert(warned[#warned]:match("no graph is open"))

    vim.cmd("silent! edit " .. vim.fn.fnameescape(dir .. "/lua/a.lua"))
    local code_win = vim.api.nvim_get_current_win()
    session_mod._set_active({
        id = "test",
        root = dir,
        paths = { commands = commands },
        win_handle = { origin_win = code_win },
    })

    -- From the current buffer to a file path, fitting by default.
    assert(graph.path(dir .. "/lua/b.lua"))
    local got = sent()
    assert(#got == 1, vim.inspect(got))
    assert(vim.deep_equal(got[1], {
        cmd = "show_path",
        from = "lua/a.lua",
        to = "lua/b.lua",
        fit = true,
    }), vim.inspect(got[1]))

    -- Node IDs pass through; explicit `from`; no fit.
    graph.path("s::main", { from = dir .. "/lua/b.lua", fit = false })
    got = sent()
    assert(got[1].from == "lua/b.lua" and got[1].to == "s::main")
    assert(got[1].fit == false)

    -- Clearing.
    graph.path(nil)
    assert(vim.deep_equal(sent(), { { cmd = "show_path" } }))

    -- From a non-file window (e.g. the graph itself): the origin window.
    vim.cmd("new")
    vim.bo.buftype = "nofile"
    graph.path("lua/b.lua")
    got = sent()
    assert(got[1].from == "lua/a.lua", vim.inspect(got[1]))
    -- ...and with no usable origin, a warning instead of a bogus command.
    session_mod._set_active({
        id = "test",
        root = dir,
        paths = { commands = commands },
        win_handle = { origin_win = -1 },
    })
    assert(graph.path("lua/b.lua") == false)
    assert(warned[#warned]:match("no path start"))
    assert(#sent() == 0)
    vim.cmd("close")

    -- A root reached through a symlink still matches buffers named by
    -- their real path (macOS `/var` -> `/private/var`).
    local link = vim.fn.tempname()
    assert((vim.uv or vim.loop).fs_symlink(dir, link))
    session_mod._set_active({
        id = "test",
        root = link,
        paths = { commands = commands },
        win_handle = { origin_win = code_win },
    })
    graph.path(link .. "/lua/b.lua")
    got = sent()
    assert(got[1].from == "lua/a.lua", vim.inspect(got[1]))
    assert(got[1].to == "lua/b.lua", vim.inspect(got[1]))
    vim.fn.delete(link)

    -- :GraphPath {to} / {from} {to} / (clear).
    if vim.fn.exists(":GraphPath") == 0 then
        vim.cmd("source " .. vim.fn.fnameescape(ROOT .. "/plugin/graph.lua"))
    end
    session_mod._set_active({
        id = "test",
        root = dir,
        paths = { commands = commands },
        win_handle = { origin_win = code_win },
    })
    vim.cmd("GraphPath " .. vim.fn.fnameescape(dir .. "/lua/b.lua"))
    vim.cmd(
        "GraphPath "
            .. vim.fn.fnameescape(dir .. "/lua/b.lua")
            .. " "
            .. vim.fn.fnameescape(dir .. "/lua/a.lua")
    )
    vim.cmd("GraphPath")
    got = sent()
    assert(#got == 3, vim.inspect(got))
    assert(got[1].from == "lua/a.lua" and got[1].to == "lua/b.lua")
    assert(got[2].from == "lua/b.lua" and got[2].to == "lua/a.lua")
    assert(got[3].from == nil and got[3].to == nil)

    vim.notify = orig_notify
    session_mod._set_active(nil)
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("layouts save exact graphs and patch changed ones", function()
    local layout = require("graph.layout")
    local config = require("graph.config")
    local root = vim.fn.tempname()
    vim.fn.mkdir(root, "p")
    local cfg = config.merge({})
    local project = { name = "project" }
    local function graph(...)
        local nodes = {}
        for _, id in ipairs({ ... }) do
            table.insert(nodes, { id = id, label = id:upper() })
        end
        return { nodes = nodes, edges = {} }
    end
    local ev = {
        positions = { a = { 1.5, -2 }, b = { 3, 4 }, c = { 5, 6 } },
        pinned = { "b" },
        temperature = 0.01,
    }
    assert(layout.load(root, project, cfg) == nil, "nothing saved yet")

    -- Reports about any other set of nodes are from a previous graph.
    assert(not layout.save(root, project, cfg, graph("a", "b"), ev))
    assert(not layout.save(root, project, cfg, graph("a", "b", "c", "d"), ev))
    assert(not layout.save(root, project, cfg, nil, ev))
    assert(layout.load(root, project, cfg) == nil)
    assert(layout.save(root, project, cfg, graph("a", "b", "c"), ev))
    assert(vim.startswith(layout.path(root, project), STATE_DIR))

    local saved = layout.load(root, project, cfg)
    local input = graph("a", "b", "c")
    local nodes, temperature = layout.apply(input.nodes, saved)
    assert(temperature == 0.01, "at rest when nothing changed")
    assert(nodes[1].x == 1.5 and nodes[1].y == -2 and nodes[1].label == "A")
    assert(nodes[2].pinned and not nodes[1].pinned)
    assert(input.nodes[1].x == nil and input.nodes[2].pinned == nil, "copies")

    -- New nodes warm the graph up a little; mostly new graphs start over.
    nodes, temperature = layout.apply(graph("a", "b", "new").nodes, saved)
    assert(nodes[1].x and not nodes[3].x and temperature > 0.1)
    nodes, temperature = layout.apply(graph("a", "x", "y").nodes, saved)
    assert(not nodes[1].x and temperature == nil)
    assert(select(2, layout.apply({}, saved)) == nil)

    -- Separate per provider and project; damaged files are ignored.
    local other = vim.fn.tempname()
    assert(layout.load(root, { name = "obsidian" }, cfg) == nil)
    assert(layout.load(other, project, cfg) == nil)
    write_file(layout.path(root, project), '{"positions": {"a": [1')
    assert(layout.load(root, project, cfg) == nil, "damaged")
    write_file(layout.path(root, project), "[]")
    assert(layout.load(root, project, cfg) == nil, "wrong shape")

    -- Not for one-off graphs, nor when turned off.
    local full = graph("a", "b", "c")
    assert(not layout.save(root, { name = "lsp" }, cfg, full, ev))
    local symbols = { name = "symbols" }
    local file_cfg = config.merge({ symbols = { scope = "current_file" } })
    assert(layout.save(root, symbols, cfg, full, ev))
    assert(not layout.save(root, symbols, file_cfg, full, ev))
    local off = config.merge({ engine = { ui = { remember_layout = false } } })
    assert(not layout.save(root, symbols, off, full, ev))
    assert(layout.load(root, symbols, off) == nil)
    vim.fn.delete(root, "rf")
end)

test("graphs reopen in the shape they were left in", function()
    vim.cmd("silent! %bwipeout!")
    local graph = require("graph")
    local layout = require("graph.layout")
    local project = require("graph.providers.project")
    local dir = vim.fn.tempname()
    for i = 1, 12 do
        write_file(
            ("%s/lua/m%d.lua"):format(dir, i),
            ('require("m%d")\n'):format(math.floor(i / 2) + 1)
        )
    end
    local file = layout.path(dir, project)
    local opts = {
        root = dir,
        provider = "project",
        config = { project = { use_git = false } },
    }
    --- Opens the graph and returns the full graph sent to the engine.
    local function open(extra)
        local session = assert(graph.sidebar(vim.tbl_extend(
            "force",
            opts,
            extra or {}
        )))
        local path = extra and session.paths.input or session.paths.commands
        local sent
        assert(vim.wait(5000, function()
            for _, line in ipairs(vim.fn.readfile(path)) do
                local data = vim.json.decode(line)
                if data.cmd == "replace_graph" or extra then
                    sent = data
                end
            end
            return sent ~= nil
        end, 20), "graph sent")
        return sent
    end
    local function read()
        return vim.json.decode(table.concat(vim.fn.readfile(file), "\n"))
    end

    local first = open()
    assert(first.temperature == nil and first.nodes[1].x == nil)
    assert(vim.wait(20000, function()
        return uv.fs_stat(file) ~= nil
    end, 50), "saved once settled")
    graph.close()
    local saved = read()
    assert(vim.tbl_count(saved.positions) == 12)

    -- Both ways of loading the graph restore it, without moving anything:
    -- a layout that changed would be saved again.
    for _, extra in ipairs({ false, { sync = true } }) do
        local again = open(extra or nil)
        assert(again.temperature == saved.temperature)
        for _, node in ipairs(again.nodes) do
            local pos = saved.positions[node.id]
            assert(node.x == pos[1] and node.y == pos[2], node.id)
        end
        local before = uv.fs_stat(file)
        vim.wait(1200)
        local after = uv.fs_stat(file)
        assert(vim.deep_equal(before.mtime, after.mtime), "stays put")

        -- Rescans describe the same nodes, so there is nothing to send.
        local cmds = require("graph.session")
        assert(cmds.refresh({ sync = true }))
        vim.wait(300)
        assert(vim.deep_equal(read(), saved), "rescans leave it alone")
        graph.close()
    end
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("impact requests open a graph and target files or nodes", function()
    vim.cmd("silent! %bwipeout!")
    local session_mod = require("graph.session")
    local graph = require("graph")
    local dir = vim.fn.tempname()
    write_file(dir .. "/lua/a.lua", "return 1\n")
    write_file(dir .. "/lua/b.lua", "return 2\n")
    local commands = dir .. "/commands.ndjson"
    write_file(commands, "")
    local function sent()
        local out = {}
        for _, line in ipairs(vim.fn.readfile(commands)) do
            table.insert(out, vim.json.decode(line))
        end
        vim.fn.writefile({}, commands)
        return out
    end
    vim.cmd("silent! edit " .. vim.fn.fnameescape(dir .. "/lua/a.lua"))
    local function fake()
        return {
            id = "test",
            root = dir,
            paths = { commands = commands },
            win_handle = { origin_win = vim.api.nvim_get_current_win() },
        }
    end
    session_mod._set_active(fake())
    local want = { cmd = "show_path", changes = true, fit = true }

    assert(graph.impact())
    want.to = "lua/a.lua"
    assert(vim.deep_equal(sent(), { want }), "current file by default")
    graph.impact(dir .. "/lua/b.lua", { fit = false })
    want.to, want.fit = "lua/b.lua", false
    assert(vim.deep_equal(sent(), { want }))
    graph.impact("s::main")
    assert(sent()[1].to == "s::main", "node IDs pass through")

    if vim.fn.exists(":GraphImpact") == 0 then
        vim.cmd("source " .. vim.fn.fnameescape(ROOT .. "/plugin/graph.lua"))
    end
    vim.cmd("GraphImpact " .. vim.fn.fnameescape(dir .. "/lua/b.lua"))
    vim.cmd("GraphImpact")
    local got = sent()
    assert(got[1].to == "lua/b.lua" and got[2].to == "lua/a.lua")

    -- Without a graph, one is opened first; the target is still the file
    -- being edited, not the new graph window.
    session_mod._set_active(nil)
    local start = session_mod.start
    local opened
    session_mod.start = function(opts)
        opened = opts
        local session = fake()
        vim.cmd("new")
        vim.bo.buftype = "nofile"
        session_mod._set_active(session)
        return session
    end
    local ok = graph.impact()
    session_mod.start = function() end
    session_mod._set_active(nil)
    local failed_open = graph.impact()
    session_mod.start = start
    assert(ok and opened.mode == "vsplit" and opened.keep_open)
    assert(sent()[1].to == "lua/a.lua")
    assert(failed_open == false, "reports when no graph could open")
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

--- Starts an in-process fake language server for the current buffer. Each
--- `handlers[method](params)` returns the result for that request.
---@param root string
---@param handlers table<string, fun(params: table): any>
---@param capabilities? table Server capabilities (defaults to all used).
---@return integer client_id
local function start_fake_lsp(root, handlers, capabilities)
    local next_id = 0
    local cmd = function(dispatchers)
        local closing = false
        local srv = {}
        function srv.request(method, params, callback, notify_reply)
            next_id = next_id + 1
            local id = next_id
            local result
            if method == "initialize" then
                result = {
                    capabilities = capabilities or {
                        callHierarchyProvider = true,
                        documentSymbolProvider = true,
                        referencesProvider = true,
                    },
                }
            elseif method == "shutdown" then
                result = vim.NIL
            elseif handlers[method] then
                result = handlers[method](params)
            else
                result = vim.NIL
            end
            vim.schedule(function()
                callback(nil, result)
                if notify_reply then
                    notify_reply(id)
                end
            end)
            return true, id
        end
        function srv.notify(method)
            if method == "exit" then
                srv.terminate()
            end
            return true
        end
        function srv.is_closing()
            return closing
        end
        function srv.terminate()
            if not closing then
                closing = true
                vim.schedule(function()
                    dispatchers.on_exit(0, 0)
                end)
            end
        end
        return srv
    end
    local id = assert(vim.lsp.start({
        name = "graph-fake",
        cmd = cmd,
        root_dir = root,
    }))
    assert(vim.wait(2000, function()
        local c = vim.lsp.get_client_by_id(id)
        return c ~= nil and c.initialized == true
    end, 10), "fake LSP initialized")
    return id
end

test("lsp call hierarchy, symbols, references, and diagnostics", function()
    vim.cmd("silent! %bwipeout!")
    local dir = vim.fn.tempname()
    local path = dir .. "/lua/calls.lua"
    write_file(path, table.concat({
        "local function helper()",
        "    return 1",
        "end",
        "",
        "local function main()",
        "    helper()",
        "    return helper()",
        "end",
        "",
        "local function other()",
        "    main()",
        "end",
    }, "\n"))
    vim.cmd("silent! edit " .. vim.fn.fnameescape(path))
    local buf = vim.api.nvim_get_current_buf()
    local uri = vim.uri_from_fname(path)
    local function range(l1, c1, l2, c2)
        return {
            start = { line = l1, character = c1 },
            ["end"] = { line = l2, character = c2 },
        }
    end
    local function item(name, first, last)
        return {
            name = name,
            kind = 12,
            uri = uri,
            range = range(first, 0, last, 3),
            selectionRange = range(first, 15, first, 15 + #name),
        }
    end
    local items = {
        helper = item("helper", 0, 2),
        main = item("main", 4, 7),
        other = item("other", 9, 11),
    }
    local outgoing = {
        main = {
            {
                to = items.helper,
                fromRanges = { range(5, 4, 5, 10), range(6, 11, 6, 17) },
            },
        },
        other = { { to = items.main, fromRanges = { range(10, 4, 10, 8) } } },
    }
    local incoming = {
        main = { { from = items.other, fromRanges = { range(10, 4, 10, 8) } } },
        helper = {
            { from = items.main, fromRanges = { range(5, 4, 5, 10) } },
        },
    }
    local client_id = start_fake_lsp(dir, {
        ["textDocument/prepareCallHierarchy"] = function(params)
            assert(params.position.line == 4)
            return { items.main }
        end,
        ["callHierarchy/outgoingCalls"] = function(params)
            return outgoing[params.item.name] or {}
        end,
        ["callHierarchy/incomingCalls"] = function(params)
            return incoming[params.item.name] or {}
        end,
        -- Only LSP knows "Thing.run" (Treesitter would never emit it).
        ["textDocument/documentSymbol"] = function()
            return {
                {
                    name = "helper",
                    kind = 12,
                    range = range(0, 0, 2, 3),
                    selectionRange = range(0, 15, 0, 21),
                },
                {
                    name = "Thing",
                    kind = 5,
                    range = range(4, 0, 11, 3),
                    selectionRange = range(4, 15, 4, 19),
                    children = {
                        {
                            name = "run",
                            kind = 6,
                            range = range(9, 0, 11, 3),
                            selectionRange = range(9, 15, 9, 20),
                        },
                    },
                },
            }
        end,
        -- The server reports one real call of helper in main (line 6),
        -- though a name match would also hit line 7.
        ["textDocument/references"] = function()
            return {
                { uri = uri, range = range(5, 4, 5, 10) },
                { uri = uri, range = range(11, 0, 11, 6) },
            }
        end,
    })

    -- 1. Call hierarchy graph rooted at `main`, both directions.
    local lsp_prov = require("graph.providers.lsp")
    local cfg = require("graph.config").merge({ lsp = { depth = 2 } })
    local graph = lsp_prov.scan({
        root = dir,
        config = cfg,
        anchor = { buf = buf, cursor = { 5, 16 } },
    })
    local by_label = {}
    for _, n in ipairs(graph.nodes) do
        by_label[n.label] = n
    end
    assert(by_label.main and by_label.helper and by_label.other)
    assert(by_label.main.active and graph.initial_focus == by_label.main.id)
    assert(by_label.main.metadata.line == 5)
    assert(by_label.main.metadata.end_line == 8)
    assert(has_directed_edge(
        graph.edges, by_label.main.id, by_label.helper.id, "calls"))
    assert(has_directed_edge(
        graph.edges, by_label.other.id, by_label.main.id, "calls"))
    local sites = lsp_prov.find_references({
        source = by_label.main.id,
        target = by_label.helper.id,
    })
    assert(#sites == 2, "both recorded call sites")
    assert(sites[1].lnum == 6 and sites[1].col == 5)
    assert(sites[2].lnum == 7 and sites[2].col == 12)

    -- Outgoing-only skips callers.
    local out_only = lsp_prov.scan({
        root = dir,
        config = require("graph.config").merge({
            lsp = { direction = "outgoing" },
        }),
        anchor = { buf = buf, cursor = { 5, 16 } },
    })
    for _, n in ipairs(out_only.nodes) do
        assert(n.label ~= "other", "no incoming callers")
    end

    -- 2. Symbols provider: LSP symbols for the open buffer, toggleable.
    local symbols = require("graph.providers.symbols")
    local function sym_ids(lsp_on)
        local g = symbols.scan({
            root = dir,
            active_path = path,
            config = require("graph.config").merge({
                symbols = { scope = "current_file", lsp_symbols = lsp_on },
            }),
        })
        local ids = {}
        for _, n in ipairs(g.nodes) do
            ids[n.id] = n
        end
        return ids
    end
    local with_lsp = sym_ids(true)
    assert(with_lsp["lua/calls.lua::Thing.run"], "LSP symbols used")
    assert(with_lsp["lua/calls.lua::Thing.run"].metadata.end_line == 12)
    assert(not sym_ids(false)["lua/calls.lua::Thing.run"], "toggle off")

    -- 3. Symbols call-edge refs: LSP sites inside the caller only.
    local refs = require("graph.refs")
    local function call_refs(lsp_on)
        return symbols.find_references({
            kind = "calls",
            source = "main",
            target = "helper",
            source_meta = { path = path, line = 5, end_line = 8 },
            target_meta = {
                path = path,
                line = 1,
                col = 16,
                symbol = "helper",
            },
            config = require("graph.config").merge({
                symbols = { lsp_refs = lsp_on },
            }),
            read_lines = refs.read_lines,
        })
    end
    local exact = call_refs(true)
    assert(#exact == 1 and exact[1].lnum == 6 and exact[1].col == 5)
    assert(#call_refs(false) == 2, "name matching when LSP refs are off")

    -- 4. Diagnostics: whole file for file nodes, ranges for symbols.
    local ns = vim.api.nvim_create_namespace("graph-test")
    vim.diagnostic.set(ns, buf, {
        { lnum = 5, col = 0, severity = vim.diagnostic.severity.ERROR,
          message = "e" },
        { lnum = 10, col = 0, severity = vim.diagnostic.severity.WARN,
          message = "w" },
        { lnum = 1, col = 0, severity = vim.diagnostic.severity.HINT,
          message = "ignored" },
    })
    local counts = require("graph.diagnostics").counts({
        nodes = {
            { id = "file", metadata = { path = path } },
            {
                id = "main",
                metadata = { path = path, line = 5, end_line = 8 },
            },
            {
                id = "other",
                metadata = { path = path, line = 10, end_line = 12 },
            },
            {
                id = "helper",
                metadata = { path = path, line = 1, end_line = 3 },
            },
        },
    })
    assert(vim.deep_equal(counts.file, { errors = 1, warnings = 1 }))
    assert(vim.deep_equal(counts.main, { errors = 1, warnings = 0 }))
    assert(vim.deep_equal(counts.other, { errors = 0, warnings = 1 }))
    assert(counts.helper == nil, "no diagnostics in range")

    vim.diagnostic.reset(ns)
    vim.lsp.stop_client(client_id, true)
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("lsp calls fall back to references without call hierarchy", function()
    vim.cmd("silent! %bwipeout!")
    local dir = vim.fn.tempname()
    local path = dir .. "/lua/calls.lua"
    write_file(path, table.concat({
        "function M.main()",
        "    return 1",
        "end",
        "",
        "local function other()",
        "    M.main()",
        "    M.main()",
        "end",
    }, "\n"))
    vim.cmd("silent! edit " .. vim.fn.fnameescape(path))
    local buf = vim.api.nvim_get_current_buf()
    local uri = vim.uri_from_fname(path)
    local function loc(line, char)
        return {
            uri = uri,
            range = {
                start = { line = line, character = char },
                ["end"] = { line = line, character = char + 4 },
            },
        }
    end
    local client_id = start_fake_lsp(dir, {
        ["textDocument/references"] = function(params)
            -- References to `main` are the two calls inside `other`. The
            -- request must target `main`, not the module table `M`.
            if params.position.line == 0 then
                assert(params.position.character == 11, "position on main")
                return { loc(5, 6), loc(6, 6) }
            end
            return {}
        end,
    }, { referencesProvider = true })

    local lsp_prov = require("graph.providers.lsp")
    assert(lsp_prov.strategy(buf).kind == "references")
    local graph = lsp_prov.scan({
        root = dir,
        config = require("graph.config").get(),
        anchor = { buf = buf, cursor = { 2, 4 } },
    })
    local by_label = {}
    for _, n in ipairs(graph.nodes) do
        by_label[n.label] = n
    end
    local root = by_label["M.main"]
    assert(root and root.active, "root is M.main")
    assert(by_label.other, "caller found from references")
    assert(has_directed_edge(graph.edges, by_label.other.id, root.id, "calls"))
    local sites = lsp_prov.find_references({
        source = by_label.other.id,
        target = root.id,
    })
    assert(#sites == 2 and sites[1].lnum == 6 and sites[2].lnum == 7)

    vim.lsp.stop_client(client_id, true)
    -- No server at all: :GraphCalls refuses instead of opening empty.
    assert(vim.wait(2000, function()
        return lsp_prov.strategy(buf) == nil
    end, 10))
    assert(require("graph").calls() == nil)
    vim.cmd("silent! %bwipeout!")
    vim.fn.delete(dir, "rf")
end)

test("project.scan resolves Rust braces, Python blocks, tsconfig", function()
    local project = require("graph.providers.project")
    local cfg = require("graph.config").merge({
        project = { use_git = false },
    })
    local dir = vim.fn.tempname()

    -- Rust multi-line nested brace groups & super::{...}.
    write_file(dir .. "/src/lib.rs", table.concat({
        "use crate::{",
        "    app::App,",
        "    sub::{alpha, beta as b},",
        "};",
    }, "\n"))
    write_file(dir .. "/src/app.rs", "pub struct App;")
    write_file(dir .. "/src/sub/mod.rs", "use super::{app};")
    write_file(dir .. "/src/sub/alpha.rs", "pub fn a() {}")
    write_file(dir .. "/src/sub/beta.rs", "pub fn b() {}")

    -- TypeScript tsconfig.json with JSONC comments, baseUrl, and paths.
    write_file(dir .. "/tsconfig.base.json", table.concat({
        "{",
        "    // shared baseUrl",
        "    \"compilerOptions\": {",
        "        \"baseUrl\": \"web\",",
        "        \"paths\": {",
        "            \"@ui/*\": [\"components/*\"],",
        "        },",
        "    },",
        "}",
    }, "\n"))
    write_file(dir .. "/tsconfig.json", table.concat({
        "{",
        "    \"extends\": \"./tsconfig.base.json\",",
        "    /* local alias */",
        "    \"compilerOptions\": {",
        "        \"paths\": {",
        "            \"@/*\": [\"*\"],",
        "            \"@ui/*\": [\"components/*\"],",
        "            \"@config\": [\"config/env\"],",
        "        },",
        "    },",
        "}",
    }, "\n"))
    write_file(dir .. "/web/main.ts", table.concat({
        "import { Button } from \"@ui/button\";",
        "import { api } from \"@/lib/api\";",
        "import env from \"@config\";",
        "import { helper } from \"shared/helper\";",
        "import React from \"react\";",
    }, "\n"))
    write_file(dir .. "/web/components/button.tsx", "export const Button = 1;")
    write_file(dir .. "/web/lib/api.ts", "export const api = 1;")
    write_file(dir .. "/web/config/env.ts", "export default {};")
    write_file(dir .. "/web/shared/helper/index.ts", "export const helper = 1;")

    -- Python multi-line parenthesized imports and submodule imports.
    write_file(dir .. "/py/main.py", table.concat({
        "from pkg.services import (",
        "    auth, # comment",
        "    billing as b,",
        ")",
        "import pkg.extra, pkg.other as o",
    }, "\n"))
    write_file(dir .. "/py/pkg/__init__.py", "")
    write_file(dir .. "/py/pkg/services/__init__.py", "from . import auth")
    write_file(dir .. "/py/pkg/services/auth.py", "pass")
    write_file(dir .. "/py/pkg/services/billing.py", "pass")
    write_file(dir .. "/py/pkg/extra.py", "pass")
    write_file(dir .. "/py/pkg/other.py", "pass")

    local g = project.scan({ root = dir, config = cfg })
    assert(has_directed_edge(g.edges, "src/lib.rs", "src/app.rs", "import"))
    assert(
        has_directed_edge(g.edges, "src/lib.rs", "src/sub/alpha.rs", "import")
    )
    assert(
        has_directed_edge(g.edges, "src/lib.rs", "src/sub/beta.rs", "import")
    )
    assert(has_directed_edge(g.edges, "src/sub/mod.rs", "src/app.rs", "import"))

    assert(has_directed_edge(
        g.edges,
        "web/main.ts",
        "web/components/button.tsx",
        "import"
    ))
    assert(
        has_directed_edge(g.edges, "web/main.ts", "web/lib/api.ts", "import")
    )
    assert(has_directed_edge(
        g.edges,
        "web/main.ts",
        "web/config/env.ts",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "web/main.ts",
        "web/shared/helper/index.ts",
        "import"
    ))

    assert(has_directed_edge(
        g.edges,
        "py/main.py",
        "py/pkg/services/auth.py",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "py/main.py",
        "py/pkg/services/billing.py",
        "import"
    ))
    assert(
        has_directed_edge(g.edges, "py/main.py", "py/pkg/extra.py", "import")
    )
    assert(
        has_directed_edge(g.edges, "py/main.py", "py/pkg/other.py", "import")
    )
    assert(has_directed_edge(
        g.edges,
        "py/pkg/services/__init__.py",
        "py/pkg/services/auth.py",
        "import"
    ))

    vim.fn.delete(dir, "rf")
end)

test("project.scan resolves Java, Kotlin, Zig, Elixir, C#, Ruby", function()
    local project = require("graph.providers.project")
    local cfg = require("graph.config").merge({
        project = { use_git = false },
    })
    local dir = vim.fn.tempname()

    -- Java & Kotlin
    write_file(dir .. "/src/main/java/com/acme/App.java", table.concat({
        "import com.acme.util.Helper;",
        "import static com.acme.util.MathOps.add;",
        "import com.acme.models.*;",
    }, "\n"))
    write_file(dir .. "/src/main/java/com/acme/util/Helper.java", "class H {}")
    write_file(dir .. "/src/main/java/com/acme/util/MathOps.java", "class M {}")
    write_file(dir .. "/src/main/java/com/acme/models/User.kt", "class User")

    -- Zig
    write_file(dir .. "/zig/main.zig", table.concat({
        "const std = @import(\"std\");",
        "const util = @import(\"./util.zig\");",
    }, "\n"))
    write_file(dir .. "/zig/util.zig", "pub const x = 1;")

    -- Elixir
    write_file(dir .. "/lib/my_app/web.ex", table.concat({
        "alias MyApp.Accounts.{User, Token}",
        "import MyApp.Helpers",
    }, "\n"))
    write_file(dir .. "/lib/my_app/accounts/user.ex", "defmodule U do end")
    write_file(dir .. "/lib/my_app/accounts/token.ex", "defmodule T do end")
    write_file(dir .. "/lib/my_app/helpers.ex", "defmodule H do end")

    -- C#
    write_file(dir .. "/cs/Program.cs", table.concat({
        "using MyApp.Services;",
        "using static MyApp.Util.Clock;",
    }, "\n"))
    write_file(dir .. "/cs/Services/Auth.cs", "class Auth {}")
    write_file(dir .. "/cs/Util/Clock.cs", "class Clock {}")

    -- Ruby
    write_file(dir .. "/app/main.rb", table.concat({
        "require_relative \"helper\"",
        "require \"core/engine\"",
    }, "\n"))
    write_file(dir .. "/app/helper.rb", "module Helper; end")
    write_file(dir .. "/lib/core/engine.rb", "module Engine; end")

    local g = project.scan({ root = dir, config = cfg })
    local app_java = "src/main/java/com/acme/App.java"
    assert(has_directed_edge(
        g.edges,
        app_java,
        "src/main/java/com/acme/util/Helper.java",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        app_java,
        "src/main/java/com/acme/util/MathOps.java",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        app_java,
        "src/main/java/com/acme/models/User.kt",
        "import"
    ))
    assert(
        has_directed_edge(g.edges, "zig/main.zig", "zig/util.zig", "import")
    )
    assert(has_directed_edge(
        g.edges,
        "lib/my_app/web.ex",
        "lib/my_app/accounts/user.ex",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "lib/my_app/web.ex",
        "lib/my_app/accounts/token.ex",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "lib/my_app/web.ex",
        "lib/my_app/helpers.ex",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "cs/Program.cs",
        "cs/Services/Auth.cs",
        "import"
    ))
    assert(has_directed_edge(
        g.edges,
        "cs/Program.cs",
        "cs/Util/Clock.cs",
        "import"
    ))
    assert(
        has_directed_edge(g.edges, "app/main.rb", "app/helper.rb", "import")
    )
    assert(has_directed_edge(
        g.edges,
        "app/main.rb",
        "lib/core/engine.rb",
        "import"
    ))

    vim.fn.delete(dir, "rf")
end)

test("git status, churn sizing, and theme git colors", function()
    local git = require("graph.git")
    local project = require("graph.providers.project")
    local theme = require("graph.theme")

    -- Pure porcelain-z parsing including rename pairs and conflicts.
    local raw = table.concat({
        "M  staged.lua",
        " M mod.lua",
        "MM both.lua",
        "?? new.lua",
        "UU conflict.lua",
        "R  renamed.lua",
        "old.lua",
        "!! ignored.lua",
        "",
    }, "\0")
    local parsed = git.parse_porcelain_z(raw)
    assert(parsed["staged.lua"].staged and not parsed["staged.lua"].modified)
    assert(parsed["mod.lua"].modified and not parsed["mod.lua"].staged)
    assert(parsed["both.lua"].staged and parsed["both.lua"].modified)
    assert(parsed["new.lua"].untracked)
    assert(parsed["conflict.lua"].conflict)
    assert(parsed["renamed.lua"].staged and parsed["old.lua"] == nil)
    assert(parsed["ignored.lua"] == nil)

    -- Real temporary git repository for status, node mapping, and churn.
    local dir = vim.fn.tempname()
    local function gcmd(args)
        local cmd = { "git", "-C", dir }
        for _, a in ipairs(args) do
            table.insert(cmd, a)
        end
        local res = vim.system(cmd):wait(4000)
        assert(res.code == 0, "git failed: " .. (res.stderr or ""))
    end
    write_file(dir .. "/hot.lua", "return 1\n")
    write_file(dir .. "/cold.lua", "return 2\n")
    gcmd({ "init", "-q" })
    gcmd({ "config", "user.email", "test@example.com" })
    gcmd({ "config", "user.name", "Tester" })
    gcmd({ "add", "." })
    gcmd({ "commit", "-q", "-m", "init" })

    write_file(dir .. "/hot.lua", "return 10\n")
    gcmd({ "add", "hot.lua" })
    gcmd({ "commit", "-q", "-m", "touch hot 1" })
    write_file(dir .. "/hot.lua", "return 20\n")
    gcmd({ "add", "hot.lua" })
    gcmd({ "commit", "-q", "-m", "touch hot 2" })

    -- Create modified, staged, and untracked files in working tree.
    write_file(dir .. "/hot.lua", "return 30\n")
    write_file(dir .. "/cold.lua", "return 22\n")
    gcmd({ "add", "cold.lua" })
    write_file(dir .. "/extra.lua", "return 3\n")

    local st = git.status(dir)
    assert(st["hot.lua"] and st["hot.lua"].modified)
    assert(st["cold.lua"] and st["cold.lua"].staged)
    assert(st["extra.lua"] and st["extra.lua"].untracked)

    local mapped = git.node_statuses(dir, {
        nodes = {
            { id = "hot.lua", metadata = { path = dir .. "/hot.lua" } },
            {
                id = "sym:hot.lua:fn",
                metadata = { path = dir .. "/hot.lua", line = 1 },
            },
            { id = "cold.lua", metadata = { path = dir .. "/cold.lua" } },
        },
    })
    assert(mapped["hot.lua"] and mapped["hot.lua"].modified)
    assert(mapped["sym:hot.lua:fn"] and mapped["sym:hot.lua:fn"].modified)
    assert(mapped["cold.lua"] and mapped["cold.lua"].staged)

    local churn = git.churn(dir, 10)
    assert(churn["hot.lua"] == 3 and churn["cold.lua"] == 1)

    local cfg = require("graph.config").merge({
        project = { use_git = false },
        git = { size_by_churn = true, churn_commits = 10 },
    })
    local g = project.scan({ root = dir, config = cfg })
    local sizes = {}
    for _, n in ipairs(g.nodes) do
        sizes[n.id] = n.size
    end
    assert(sizes["hot.lua"] > sizes["cold.lua"])
    assert(sizes["cold.lua"] > sizes["extra.lua"])

    -- Theme extraction picks up GitSigns highlight overrides.
    vim.api.nvim_set_hl(0, "GitSignsChange", { fg = "#e0af68" })
    vim.api.nvim_set_hl(0, "GitSignsAdd", { fg = "#9ece6a" })
    local extracted = theme.extract()
    assert(extracted.git_modified == "#e0af68")
    assert(extracted.git_staged == "#9ece6a")

    vim.fn.delete(dir, "rf")
end)

test("git features work for a project nested inside a repository", function()
    local git = require("graph.git")
    local repo = vim.fn.tempname()
    local root = repo .. "/my pkgs/app"
    local function gcmd(...)
        local res = vim.system({ "git", "-C", repo, ... }):wait(4000)
        assert(res.code == 0, "git failed: " .. (res.stderr or ""))
    end
    local function keys(tbl)
        local out = vim.tbl_keys(tbl)
        table.sort(out)
        return table.concat(out, ",")
    end
    write_file(root .. "/src/a.lua", 'require("src.b")\n')
    write_file(root .. "/src/b.lua", "return 1\n")
    -- Same relative path at the repository top level: must never match.
    write_file(repo .. "/src/b.lua", "return 1\n")
    gcmd("init", "-q")
    gcmd("config", "user.email", "test@example.com")
    gcmd("config", "user.name", "Tester")
    gcmd("add", ".")
    gcmd("commit", "-q", "-m", "init")
    write_file(repo .. "/src/b.lua", "return 2\n")
    gcmd("commit", "-q", "-a", "-m", "outside")
    write_file(repo .. "/src/b.lua", "return 3\n")
    assert(keys(git.status(root)) == "", "outside changes are ignored")

    write_file(root .. "/src/a.lua", 'require("src.b")\n-- edit\n')
    write_file(root .. "/new.lua", "return 0\n")
    assert(keys(git.status(root)) == "new.lua,src/a.lua")
    local async
    git.status_async(root, function(st)
        async = st
    end)
    assert(vim.wait(4000, function()
        return async ~= nil
    end))
    assert(vim.deep_equal(async, git.status(root)), vim.inspect(async))

    assert(keys(git.diff_files(root, "HEAD~1")) == "src/a.lua")
    local churn = git.churn(root, 10)
    assert(keys(churn) == "src/a.lua,src/b.lua", vim.inspect(churn))
    assert(churn["src/b.lua"] == 1, "outside commits are not counted")

    local cfg = require("graph.config").merge({ git = { diff_depth = 0 } })
    local g = require("graph.providers.diff").scan({
        root = root,
        config = cfg,
    })
    local ids = {}
    for _, n in ipairs(g.nodes) do
        ids[n.id] = true
    end
    assert(keys(ids) == "new.lua,src/a.lua", vim.inspect(ids))
    vim.fn.delete(repo, "rf")
end)

test("diff provider filters blast radius and delegates refs", function()
    local diff_prov = require("graph.providers.diff")
    local providers = require("graph.providers")
    assert(providers.get("diff") == diff_prov)

    local dir = vim.fn.tempname()
    local function gcmd(args)
        local cmd = { "git", "-C", dir }
        for _, a in ipairs(args) do
            table.insert(cmd, a)
        end
        local res = vim.system(cmd):wait(4000)
        assert(res.code == 0, "git failed: " .. (res.stderr or ""))
    end

    -- Chain: app.lua -> svc.lua -> core.lua; far.lua is isolated.
    write_file(dir .. "/lua/core.lua", "return { x = 1 }\n")
    write_file(dir .. "/lua/svc.lua", "local c = require('core')\nreturn c\n")
    write_file(dir .. "/lua/app.lua", "local s = require('svc')\nreturn s\n")
    write_file(dir .. "/lua/far.lua", "return {}\n")
    gcmd({ "init", "-q" })
    gcmd({ "config", "user.email", "test@example.com" })
    gcmd({ "config", "user.name", "Tester" })
    gcmd({ "add", "." })
    gcmd({ "commit", "-q", "-m", "init" })

    -- Modify core.lua only.
    write_file(dir .. "/lua/core.lua", "return { x = 2 }\n")

    local function id_set(g)
        local s = {}
        for _, n in ipairs(g.nodes) do
            s[n.id] = n
        end
        return s
    end

    -- Depth 0: only changed file, tagged git:changed.
    local cfg0 = require("graph.config").merge({
        project = { use_git = false },
        git = { diff_depth = 0 },
    })
    local g0 = diff_prov.scan({ root = dir, config = cfg0 })
    local s0 = id_set(g0)
    assert(#g0.nodes == 1 and s0["lua/core.lua"] ~= nil)
    assert(vim.tbl_contains(s0["lua/core.lua"].tags, "git:changed"))
    assert(g0.initial_focus == "lua/core.lua")

    -- Depth 1: core.lua + direct dependent svc.lua.
    local cfg1 = require("graph.config").merge({
        project = { use_git = false },
        git = { diff_depth = 1 },
    })
    local g1 = diff_prov.scan({ root = dir, config = cfg1 })
    local s1 = id_set(g1)
    assert(#g1.nodes == 2 and s1["lua/core.lua"] and s1["lua/svc.lua"])
    assert(s1["lua/app.lua"] == nil and s1["lua/far.lua"] == nil)
    assert(#g1.edges == 1)

    -- Depth 2: reaches app.lua, still excludes unrelated far.lua.
    local cfg2 = require("graph.config").merge({
        project = { use_git = false },
        git = { diff_depth = 2 },
    })
    local g2 = diff_prov.scan({ root = dir, config = cfg2 })
    local s2 = id_set(g2)
    assert(#g2.nodes == 3 and s2["lua/app.lua"] and s2["lua/far.lua"] == nil)

    -- Diff against HEAD~1 after committing picks up committed changes too.
    gcmd({ "add", "lua/core.lua" })
    gcmd({ "commit", "-q", "-m", "update core" })
    local g_clean = diff_prov.scan({ root = dir, config = cfg1 })
    assert(#g_clean.nodes == 0)
    local cfg_base = require("graph.config").merge({
        project = { use_git = false },
        git = { diff_depth = 1, base = "HEAD~1" },
    })
    local g_base = diff_prov.scan({ root = dir, config = cfg_base })
    local sb = id_set(g_base)
    assert(#g_base.nodes == 2 and sb["lua/core.lua"] and sb["lua/svc.lua"])

    -- find_references delegates cleanly to project.
    local refs = diff_prov.find_references({
        root = dir,
        source = "lua/svc.lua",
        target = "lua/core.lua",
        source_meta = { path = dir .. "/lua/svc.lua" },
        read_lines = function(p)
            return vim.fn.readfile(p)
        end,
    })
    assert(#refs == 1 and refs[1].lnum == 1)

    -- get_options reflects diff_depth for drawer Provider tab.
    local opts = diff_prov.get_options(cfg2)
    assert(#opts == 1 and opts[1].key == "diff_depth" and opts[1].value == "2")

    vim.fn.delete(dir, "rf")
end)

vim.fn.delete(STATE_DIR, "rf")
print(string.format("\nSummary: %d passed, %d failed", passed, failed))
if failed > 0 then
    vim.cmd("cq 1")
end

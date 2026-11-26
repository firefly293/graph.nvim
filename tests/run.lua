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

--- Checks that `edges` contains an undirected link between `a` and `b`.
---@param edges table[]
---@param a string
---@param b string
---@return boolean
local function has_edge(edges, a, b)
    local lo = a < b and a or b
    local hi = a < b and b or a
    for _, edge in ipairs(edges) do
        if edge.source == lo and edge.target == hi then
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

    cfg.live.sync_colorscheme = false
    local no_sync = theme.resolve(cfg)
    assert(no_sync.bg == nil)
    assert(no_sync.accent == "#ff00ff")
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

print(string.format("\nSummary: %d passed, %d failed", passed, failed))
if failed > 0 then
    vim.cmd("cq 1")
end

--- Workspace scan benchmark, run in CI (see .github/workflows/bench-lua.yml).
---
--- Usage: nvim --headless -u NONE -l tests/bench.lua <plugin> <out> [<base>]
---
--- Scans a generated 1000-file project with the plugin checkout at <plugin>
--- and writes the timings to <out> as JSON. With <base> (the JSON of another
--- run) it prints a Markdown comparison. "Longest freeze" is the longest time
--- the main loop was blocked, i.e. how long the editor ignored input.

local plugin, out_path, base_path = arg[1], arg[2], arg[3]
vim.opt.rtp:prepend(plugin)
local uv = vim.uv or vim.loop

local FILES = 1000
local RUNS = 7

local dir = vim.fn.tempname()

local TEMPLATES = {
    lua = {
        'local m%d = require("pkg%d.mod%d")',
        "local function fn_%d(a, b) return helper_%d(a) + b * %d end",
    },
    rs = {
        "use crate::pkg%d::{mod%d, mod%d};",
        "pub fn fn_%d(a: u32) -> u32 { helper_%d(a) + %d }",
    },
    ts = {
        'import { a%d } from "../pkg%d/mod%d";',
        "export function fn_%d(a) { return helper_%d(a) + %d; }",
    },
    py = {
        "from pkg%d.mod%d import fn_%d",
        "def fn_%d(a): return helper_%d(a) + %d",
    },
    md = {
        "See [[mod%d]] and [text](pkg%d/mod%d.md) #topic",
        "Paragraph %d with some words, mentioning item %d and %d.",
    },
}
local EXTS = { "lua", "rs", "ts", "py" }

--- Writes a file with 8 link lines and 150 ordinary ones.
local function write(rel, ext, seed)
    local links, body = unpack(TEMPLATES[ext])
    local lines = {}
    for i = 1, 8 do
        local n = (seed * 7 + i * 13) % (FILES / 4)
        table.insert(lines, links:format(n % 20, n % 20, n))
    end
    for i = 1, 150 do
        table.insert(lines, body:format(i, i + 1, seed))
    end
    local path = dir .. "/" .. rel
    vim.fn.mkdir(vim.fn.fnamemodify(path, ":h"), "p")
    vim.fn.writefile(lines, path)
end

local code, notes = {}, {}
for i = 0, FILES - 1 do
    local ext = EXTS[i % #EXTS + 1]
    local n = math.floor(i / #EXTS)
    local rel = ("code/pkg%d/mod%d.%s"):format(n % 20, n, ext)
    table.insert(code, { rel = rel, ext = ext })
    local note = ("vault/pkg%d/mod%d.md"):format(i % 20, i)
    table.insert(notes, { rel = note, ext = "md" })
end
for i, file in ipairs(code) do
    write(file.rel, file.ext, i)
end
for i, file in ipairs(notes) do
    write(file.rel, file.ext, i)
end

local scanner = require("graph.scanner")
local cfg = require("graph.config").merge({ project = { use_git = false } })

--- Runs one scan, returning total and longest-freeze milliseconds.
local function measure(provider, root, cache, dirty)
    collectgarbage()
    local result
    local freeze, last = 0, uv.hrtime()
    local timer = uv.new_timer()
    local function tick()
        local now = uv.hrtime()
        freeze = math.max(freeze, now - last)
        last = now
    end
    timer:start(0, 1, tick)
    local started = uv.hrtime()
    scanner.scan_async(
        provider,
        { root = root, config = cfg },
        cache,
        { dirty_paths = dirty },
        function(res)
            result = res
        end
    )
    assert(vim.wait(60000, function()
        return result ~= nil
    end, 1), "scan timed out")
    tick()
    timer:stop()
    timer:close()
    assert(#result.nodes > 0 and #result.edges > 0, "empty graph")
    return (last - started) / 1e6, freeze / 1e6
end

local function median(values)
    table.sort(values)
    return values[math.ceil(#values / 2)]
end

local results, order = {}, {}
local function record(name, runs)
    local total, freeze = {}, {}
    for _, run in ipairs(runs) do
        table.insert(total, run[1])
        table.insert(freeze, run[2])
    end
    results[name .. ": total"] = median(total)
    results[name .. ": longest freeze"] = median(freeze)
    vim.list_extend(order, { name .. ": total", name .. ": longest freeze" })
end

for _, case in ipairs({
    { name = "project", root = "code", files = code },
    { name = "symbols", root = "code", files = code },
    { name = "obsidian", root = "vault", files = notes },
}) do
    local provider = require("graph.providers." .. case.name)
    local root = dir .. "/" .. case.root
    local first, save = {}, {}
    local cache
    for _ = 1, RUNS do
        cache = scanner.new_cache()
        table.insert(first, { measure(provider, root, cache, nil) })
    end
    for i = 1, RUNS do
        local file = case.files[i]
        write(file.rel, file.ext, i + 1000)
        local rel = file.rel:sub(#case.root + 2)
        local run = { measure(provider, root, cache, { [rel] = true }) }
        table.insert(save, run)
    end
    record(case.name .. " first scan", first)
    record(case.name .. " save", save)
end
vim.fn.delete(dir, "rf")
vim.fn.writefile({ vim.json.encode(results) }, out_path)

local base = base_path
    and vim.json.decode(table.concat(vim.fn.readfile(base_path), "\n"))
local lines = {
    ("## Workspace scan (%d files)"):format(FILES),
    "",
    base and "| Benchmark | Head | Base | Change |" or "| Benchmark | Head |",
    base and "| --- | ---: | ---: | ---: |" or "| --- | ---: |",
}
for _, name in ipairs(order) do
    local ms = results[name]
    local row = ("| %s | %.1f ms |"):format(name, ms)
    if base and base[name] then
        local change = (ms / base[name] - 1) * 100
        row = row .. (" %.1f ms | %+.0f%% |"):format(base[name], change)
    end
    table.insert(lines, row)
end
io.write(table.concat(lines, "\n"), "\n")

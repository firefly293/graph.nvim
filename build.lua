--- Installs the engine. lazy.nvim runs this after installing or updating the
--- plugin; elsewhere, run `nvim --headless -l build.lua`.

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
package.path = root .. "/lua/?.lua;" .. package.path

local result
-- Not `require`: during an update, that may return the previous version.
assert(loadfile(root .. "/lua/graph/install.lua"))().install({
    on_done = function(ok, info)
        result = { ok = ok, info = info }
    end,
})

-- lazy.nvim runs this in a coroutine, resuming it until it is done.
if coroutine.running() then
    while not result do
        coroutine.yield()
    end
else
    vim.wait(15 * 60 * 1000, function()
        return result ~= nil
    end)
end
assert(result, "graph.nvim: installing the engine timed out")
assert(result.ok, result.info)

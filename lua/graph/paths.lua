--- Path containment checks.

local M = {}

local uv = vim.uv or vim.loop

--- Returns `true` if writing `path` stays inside `root` once symlinks are
--- followed. Works for paths that do not exist yet. Links to nothing count as
--- outside, since writing through one creates its target.
---@param root string
---@param path string
---@return boolean
function M.is_inside(root, path)
    local real_root = uv.fs_realpath(root)
    if not real_root then
        return false
    end
    real_root = vim.fs.normalize(real_root)
    local current = vim.fs.normalize(path)
    while not uv.fs_lstat(current) do
        local parent = vim.fs.dirname(current)
        if not parent or parent == current then
            return false
        end
        current = parent
    end
    local real = uv.fs_realpath(current)
    if not real then
        return false
    end
    real = vim.fs.normalize(real)
    local prefix = real_root:gsub("/+$", "") .. "/"
    return real == real_root or real:sub(1, #prefix) == prefix
end

return M

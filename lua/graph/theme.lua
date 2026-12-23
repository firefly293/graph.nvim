--- Neovim colorscheme highlight extraction and engine ThemeConfig builder.

local M = {}

--- Formats a 24-bit integer RGB color as a `#rrggbb` hex string.
---@param value integer|nil
---@return string|nil
local function int_to_hex(value)
    if type(value) ~= "number" then
        return nil
    end
    return string.format("#%06x", value)
end

--- Reads non-linked highlight attributes (`fg`, `bg`) for a highlight group.
---@param name string
---@return { fg?: string, bg?: string }
local function get_hl(name)
    local ok, hl = pcall(vim.api.nvim_get_hl, 0, { name = name, link = false })
    if not ok or type(hl) ~= "table" then
        return {}
    end
    return {
        fg = int_to_hex(hl.fg),
        bg = int_to_hex(hl.bg),
    }
end

--- Picks the first non-nil value from a variadic list of candidates.
---@param ... string|nil
---@return string|nil
local function first(...)
    for i = 1, select("#", ...) do
        local v = select(i, ...)
        if v ~= nil then
            return v
        end
    end
    return nil
end

--- Blend-reference colors used when the colorscheme leaves `Normal`
--- transparent (no `bg`/`fg`), keyed by `vim.o.background`.
local FALLBACK = {
    dark = { bg = "#16161e", fg = "#c0caf5" },
    light = { bg = "#f5f5f5", fg = "#1f2335" },
}

--- Returns the highlight group Neovim uses for default-colored cells in `win`,
--- honoring floating windows (`NormalFloat`) and `'winhighlight'` remaps.
---@param win integer|nil
---@return string
function M.window_group(win)
    if not win or not vim.api.nvim_win_is_valid(win) then
        return "Normal"
    end
    local is_float = vim.api.nvim_win_get_config(win).relative ~= ""
    local remap = {}
    for entry in vim.wo[win].winhighlight:gmatch("[^,]+") do
        local from, to = entry:match("^%s*([^:%s]+):%s*(%S+)")
        if from then
            remap[from] = to
        end
    end
    if is_float and remap.NormalFloat then
        return remap.NormalFloat
    end
    if remap.Normal then
        return remap.Normal
    end
    return is_float and "NormalFloat" or "Normal"
end

--- Extracts available `#rrggbb` colors from the active Neovim colorscheme.
---
--- `bg`/`fg` come from the highlight group backing `win` (falling back to
--- `Normal`, as Neovim does), or from a `vim.o.background` default when the
--- colorscheme is transparent. Other missing groups are omitted so the Rust
--- engine falls back cleanly to its built-in defaults.
---@param win integer|nil Graph window used to pick `Normal`/`NormalFloat`.
---@return table
function M.extract(win)
    local normal = get_hl("Normal")
    local base = get_hl(M.window_group(win))
    local comment = get_hl("Comment")
    local func = get_hl("Function")
    local special = get_hl("Special")
    local constant = get_hl("Constant")
    local warn = get_hl("DiagnosticWarn")
    local err = get_hl("DiagnosticError")
    local info = get_hl("DiagnosticInfo")
    local hint = get_hl("DiagnosticHint")
    local gs_change = get_hl("GitSignsChange")
    local gs_add = get_hl("GitSignsAdd")
    local changed = get_hl("Changed")
    local added = get_hl("Added")
    local removed = get_hl("Removed")
    local diff_change = get_hl("DiffChange")
    local diff_add = get_hl("DiffAdd")
    local diff_delete = get_hl("DiffDelete")
    local border = get_hl("FloatBorder")
    local separator = get_hl("WinSeparator")
    local status = get_hl("StatusLine")
    local fallback = FALLBACK[vim.o.background] or FALLBACK.dark

    local extracted = {
        bg = first(base.bg, normal.bg, fallback.bg),
        fg = first(base.fg, normal.fg, fallback.fg),
        dim = comment.fg,
        accent = first(func.fg, info.fg, special.fg),
        accent2 = first(constant.fg, warn.fg, special.fg),
        border = first(border.fg, separator.fg, comment.fg),
        error = err.fg,
        warn = warn.fg,
        git_modified = first(gs_change.fg, changed.fg, diff_change.fg),
        git_staged = first(gs_add.fg, added.fg, diff_add.fg),
        git_untracked = first(hint.fg, comment.fg),
        git_conflict = first(err.fg, removed.fg, diff_delete.fg),
        status_bg = status.bg,
        status_fg = status.fg,
    }

    -- Strip nil entries so JSON serialization only emits resolved colors.
    local out = {}
    for k, v in pairs(extracted) do
        if v ~= nil then
            out[k] = v
        end
    end
    return out
end

--- Resolves the final `ThemeConfig` table for `cfg`, layering explicit
--- `cfg.engine.theme` overrides on top of extracted Neovim highlights when
--- `cfg.live.sync_colorscheme` is enabled.
---
--- When syncing without an explicit `bg`, enables `terminal_bg` so Neovim
--- paints the canvas with the graph window's own highlight (including
--- transparency and `'winblend'`), keeping the extracted `bg` only as the
--- blend target for derived colors.
---@param cfg GraphConfig
---@param win integer|nil Graph window used to pick `Normal`/`NormalFloat`.
---@return table
function M.resolve(cfg, win)
    local explicit = vim.deepcopy((cfg.engine and cfg.engine.theme) or {})
    if not (cfg.live and cfg.live.sync_colorscheme) then
        return explicit
    end
    local resolved = vim.tbl_deep_extend("force", M.extract(win), explicit)
    if explicit.bg == nil and resolved.terminal_bg == nil then
        resolved.terminal_bg = true
    end
    return resolved
end

return M

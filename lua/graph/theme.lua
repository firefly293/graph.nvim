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

--- Extracts available `#rrggbb` colors from the active Neovim colorscheme.
---
--- Missing groups or terminal-default (`nil`) colors are omitted so the Rust
--- engine falls back cleanly to its built-in defaults.
---@return table
function M.extract()
    local normal = get_hl("Normal")
    local comment = get_hl("Comment")
    local func = get_hl("Function")
    local special = get_hl("Special")
    local constant = get_hl("Constant")
    local warn = get_hl("DiagnosticWarn")
    local info = get_hl("DiagnosticInfo")
    local border = get_hl("FloatBorder")
    local separator = get_hl("WinSeparator")
    local status = get_hl("StatusLine")

    local extracted = {
        bg = normal.bg,
        fg = normal.fg,
        dim = comment.fg,
        accent = first(func.fg, info.fg, special.fg),
        accent2 = first(constant.fg, warn.fg, special.fg),
        border = first(border.fg, separator.fg, comment.fg),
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
---@param cfg GraphConfig
---@return table
function M.resolve(cfg)
    local explicit = vim.deepcopy((cfg.engine and cfg.engine.theme) or {})
    if cfg.live and cfg.live.sync_colorscheme then
        return vim.tbl_deep_extend("force", M.extract(), explicit)
    end
    return explicit
end

return M

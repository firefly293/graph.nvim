--- Window creation, sizing, cleanup, and file-opening helpers for graph.nvim.

local M = {}

---@class GraphWindowHandle
---@field buf integer Scratch terminal buffer handle.
---@field win integer Window handle displaying `buf`.
---@field origin_win integer Editor window active before opening the graph.
---@field mode string Window layout mode ("float"|"vsplit"|"split"|"tab").
---@field has_nvim_border boolean True when Neovim renders a float border.

--- Resolves a fractional (`<= 1`) or absolute (`> 1`) dimension in cells.
---@param value number|nil
---@param total integer
---@param min_val integer
---@return integer
local function resolve_dim(value, total, min_val)
    local raw = value or 0.85
    local size = raw <= 1 and math.floor(total * raw) or math.floor(raw)
    return math.max(min_val, math.min(total, size))
end

--- Returns `true` if `win` is valid and not a floating window.
---@param win integer|nil
---@return boolean
local function is_normal_win(win)
    if not win or not vim.api.nvim_win_is_valid(win) then
        return false
    end
    local cfg = vim.api.nvim_win_get_config(win)
    return (cfg.relative or "") == ""
end

--- Finds an editable non-floating window, preferring `preferred`.
---@param preferred integer|nil
---@return integer|nil
local function find_target_win(preferred)
    if is_normal_win(preferred) then
        return preferred
    end
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
        if is_normal_win(win) then
            return win
        end
    end
    return nil
end

--- Opens a scratch buffer in the configured window layout (`float`, `vsplit`,
--- `split`, or `tab`), or in `reuse_win` when given (keeping its layout).
---@param win_cfg GraphWindowConfig
---@param mode_override? string
---@param reuse_win? integer Existing non-floating window to display in.
---@return GraphWindowHandle
function M.open(win_cfg, mode_override, reuse_win)
    local origin_win = vim.api.nvim_get_current_win()
    local mode = mode_override or win_cfg.mode or "float"
    local buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "wipe"

    local win
    local has_nvim_border = false

    if is_normal_win(reuse_win) then
        ---@cast reuse_win integer
        win = reuse_win
        vim.api.nvim_set_current_win(win)
        vim.api.nvim_win_set_buf(win, buf)
        if mode == "float" then
            mode = "vsplit"
        end
    elseif mode == "vsplit" then
        local vcfg = win_cfg.vsplit or {}
        local cmd = vcfg.side == "left" and "topleft vsplit"
            or "botright vsplit"
        vim.cmd(cmd)
        win = vim.api.nvim_get_current_win()
        vim.api.nvim_win_set_buf(win, buf)
        local w = resolve_dim(vcfg.width or 0.38, vim.o.columns, 24)
        pcall(vim.api.nvim_win_set_width, win, w)
        vim.wo[win].winfixwidth = true
    elseif mode == "split" then
        local scfg = win_cfg.split or {}
        local cmd = scfg.side == "top" and "topleft split" or "botright split"
        vim.cmd(cmd)
        win = vim.api.nvim_get_current_win()
        vim.api.nvim_win_set_buf(win, buf)
        local h = resolve_dim(scfg.height or 0.40, vim.o.lines, 10)
        pcall(vim.api.nvim_win_set_height, win, h)
        vim.wo[win].winfixheight = true
    elseif mode == "tab" then
        vim.cmd("tabnew")
        win = vim.api.nvim_get_current_win()
        vim.api.nvim_win_set_buf(win, buf)
    else
        mode = "float"
        local fcfg = win_cfg.float or {}
        local total_w = math.max(20, vim.o.columns)
        local total_h = math.max(8, vim.o.lines - vim.o.cmdheight - 1)
        local w = resolve_dim(fcfg.width or 0.85, total_w, 20)
        local h = resolve_dim(fcfg.height or 0.85, total_h, 8)
        local row = math.max(0, math.floor((total_h - h) / 2))
        local col = math.max(0, math.floor((total_w - w) / 2))
        local border = fcfg.border or "none"
        has_nvim_border = border ~= "none" and border ~= ""

        win = vim.api.nvim_open_win(buf, true, {
            relative = "editor",
            width = w,
            height = h,
            row = row,
            col = col,
            style = "minimal",
            border = border,
        })
    end

    if vim.api.nvim_win_is_valid(win) then
        vim.wo[win].number = false
        vim.wo[win].relativenumber = false
        vim.wo[win].signcolumn = "no"
        vim.wo[win].foldcolumn = "0"
    end

    return {
        buf = buf,
        win = win,
        origin_win = origin_win,
        mode = mode,
        has_nvim_border = has_nvim_border,
    }
end

--- Runs `cmd` as a terminal job in the current buffer. Uses
--- `jobstart(..., { term = true })` on Neovim 0.11+, where `termopen()` is
--- deprecated, and `termopen()` on 0.10, which lacks the `term` option.
---@param cmd string[]
---@param opts table Job options (`on_exit`, etc.).
---@return integer job_id
function M.start_terminal(cmd, opts)
    if vim.fn.has("nvim-0.11") == 1 then
        return vim.fn.jobstart(
            cmd,
            vim.tbl_extend("force", opts, { term = true })
        )
    end
    -- An empty Lua table converts to a list, which `termopen()` rejects.
    return vim.fn.termopen(cmd, next(opts) and opts or vim.empty_dict())
end

--- Closes the graph window and deletes its scratch terminal buffer if valid.
---@param handle GraphWindowHandle|nil
function M.close(handle)
    if not handle then
        return
    end
    if handle.win and vim.api.nvim_win_is_valid(handle.win) then
        pcall(vim.api.nvim_win_close, handle.win, true)
    end
    if handle.buf and vim.api.nvim_buf_is_valid(handle.buf) then
        pcall(vim.api.nvim_buf_delete, handle.buf, { force = true })
    end
end

--- Opens `file_path` in `origin_win` using `action` (`open`, `vsplit`,
--- `split`, `tab`, or `select`) and jumps to optional `pos = { line, col }`.
---@param origin_win integer|nil
---@param file_path string
---@param action string
---@param pos? { line?: integer, col?: integer }
function M.open_file(origin_win, file_path, action, pos)
    if action == "select" or type(file_path) ~= "string" or file_path == "" then
        return
    end

    local target = find_target_win(origin_win)
    if target then
        vim.api.nvim_set_current_win(target)
    else
        vim.cmd("enew")
    end

    local commands = { vsplit = "vsplit", split = "split", tab = "tabedit" }
    -- Never built as a command string: file names may contain line breaks,
    -- which would end the command and run the rest of the name. Made absolute
    -- so that a leading `+` is not read as an option.
    vim.api.nvim_cmd({
        cmd = commands[action] or "edit",
        args = { vim.fn.fnamemodify(file_path, ":p") },
        magic = { file = false, bar = false },
    }, {})

    if
        type(pos) == "table"
        and type(pos.line) == "number"
        and pos.line >= 1
    then
        local col = type(pos.col) == "number" and math.max(0, pos.col - 1) or 0
        pcall(vim.api.nvim_win_set_cursor, 0, { pos.line, col })
        pcall(vim.cmd, "normal! zz")
    end
end

return M

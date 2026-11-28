--- Small LSP helpers shared by graph providers: version-compatible requests,
--- client lookup, and URI / position conversion.

local M = {}

--- Whether `Client:request()` method syntax is available (Neovim 0.11+).
local HAS_METHODS = vim.fn.has("nvim-0.11") == 1

--- Returns clients supporting `method`, optionally attached to `bufnr` or
--- whose workspace contains `path`.
---@param method string
---@param opts? { bufnr?: integer, path?: string }
---@return vim.lsp.Client[]
function M.clients(method, opts)
    opts = opts or {}
    local clients = vim.lsp.get_clients({ bufnr = opts.bufnr, method = method })
    if not opts.path then
        return clients
    end
    local path = vim.fs.normalize(opts.path)
    return vim.tbl_filter(function(client)
        local root = client.root_dir or (client.config or {}).root_dir
        if type(root) ~= "string" then
            return true
        end
        root = vim.fs.normalize(root)
        return path == root or path:sub(1, #root + 1) == root .. "/"
    end, clients)
end

--- Returns a buffer attached to `client` (needed for some request APIs).
---@param client vim.lsp.Client
---@return integer|nil
function M.attached_buf(client)
    for bufnr in pairs(client.attached_buffers or {}) do
        if vim.api.nvim_buf_is_valid(bufnr) then
            return bufnr
        end
    end
    return nil
end

--- Sends `method` asynchronously; `cb(err, result)` runs on the main loop.
---@param client vim.lsp.Client
---@param method string
---@param params table
---@param bufnr integer|nil
---@param cb fun(err: any, result: any)
---@return boolean sent
function M.request(client, method, params, bufnr, cb)
    local handler = function(err, result)
        cb(err, result)
    end
    local ok
    if HAS_METHODS then
        ok = client:request(method, params, handler, bufnr)
    else
        ok = client.request(method, params, handler, bufnr)
    end
    return ok ~= false
end

--- Sends `method` and waits up to `timeout_ms` for the result.
---@param client vim.lsp.Client
---@param method string
---@param params table
---@param bufnr integer|nil
---@param timeout_ms integer
---@return any result, any err
function M.request_sync(client, method, params, bufnr, timeout_ms)
    local res, err
    if HAS_METHODS then
        res, err = client:request_sync(method, params, timeout_ms, bufnr)
    else
        res, err = client.request_sync(method, params, timeout_ms, bufnr)
    end
    if not res then
        return nil, err
    end
    return res.result, res.err
end

--- Converts an LSP URI to a file path.
---@param uri string
---@return string
function M.uri_to_path(uri)
    return vim.uri_to_fname(uri)
end

--- Converts a file path to an LSP URI.
---@param path string
---@return string
function M.path_to_uri(path)
    return vim.uri_from_fname(path)
end

--- Converts a 0-based LSP `character` offset on `line` to a 1-based byte
--- column, honoring `encoding` (`utf-16` by default). Falls back to treating
--- the offset as bytes when conversion isn't possible.
---@param line string|nil
---@param character integer
---@param encoding? string
---@return integer
function M.byte_col(line, character, encoding)
    if not line or character <= 0 then
        return character + 1
    end
    encoding = encoding or "utf-16"
    if encoding == "utf-8" then
        return math.min(character, #line) + 1
    end
    local ok, idx = pcall(vim.str_byteindex, line, encoding, character, false)
    if not ok then
        ok, idx =
            pcall(vim.str_byteindex, line, character, encoding == "utf-16")
    end
    if ok and type(idx) == "number" then
        return idx + 1
    end
    return math.min(character, #line) + 1
end

--- Converts a 0-based byte column on `line` to an LSP `character` offset in
--- `encoding` (`utf-16` by default), across Neovim API versions.
---@param line string
---@param byte_col integer
---@param encoding? string
---@return integer
function M.lsp_character(line, byte_col, encoding)
    encoding = encoding or "utf-16"
    if encoding == "utf-8" or byte_col <= 0 then
        return byte_col
    end
    byte_col = math.min(byte_col, #line)
    local ok, idx = pcall(vim.str_utfindex, line, encoding, byte_col, false)
    if ok and type(idx) == "number" then
        return idx
    end
    local ok_old, utf32, utf16 = pcall(vim.str_utfindex, line, byte_col)
    if ok_old then
        return (encoding == "utf-32" and utf32 or utf16) or byte_col
    end
    return byte_col
end

--- Returns the offset encoding a client negotiated.
---@param client vim.lsp.Client
---@return string
function M.encoding(client)
    return client.offset_encoding or "utf-16"
end

--- Maps an LSP `SymbolKind` number to a graph node kind, or `nil` for kinds
--- not shown in the graph (variables, fields, constants, ...).
---@param kind integer
---@return string|nil
function M.symbol_kind(kind)
    local map = {
        [2] = "module",
        [3] = "module",
        [5] = "class",
        [6] = "method",
        [9] = "method",
        [10] = "struct",
        [11] = "struct",
        [12] = "function",
        [23] = "struct",
    }
    return map[kind]
end

return M

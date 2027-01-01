local drafts = { main = {}, side = {} }
local query = { get = function(self) return self.value end }
local toast = { show = function() error("unexpected warning") end }
local function chip_id(kind) return kind end
local M = {}
function M.peek_cargo(key) return drafts[key or "main"] end
function M.push_cargo(key, item) table.insert(M.peek_cargo(key), item) end
-- NAVIGATION
assert(not M.paste_text("short paste"))
assert(not M.paste_text(string.rep("x", 1999)))
assert(M.paste_text(string.rep("x", 2000)))
local value = string.rep("x", 383) .. "🌙" .. string.rep("α\r\n", 80000) .. "  "
assert(M.paste_text(value))
assert(utf8.len(drafts.main[2].preview) == 383)
local pack = M.pack(drafts.main, "read these", "read these")
assert(pack.typed == "read these" and #pack.attachments == 2)
assert(pack.attachments[2].pasted_text == value and pack.attachments[2].name ~= pack.attachments[1].name)
local multiline = string.rep("row\n", 19)
assert(M.paste_text(multiline, "side"))
assert(M.pack(drafts.side, "", "").attachments[1].pasted_text == multiline)
M.include_folder("C:/sample", "side")
M.include_folder("C:/sample", "side")
assert(#drafts.side == 2 and #drafts.main == 2)
assert(M.pack(drafts.side, "review", "").typed == "review\n\nAdditional project folder: C:/sample")
local chat = {title = "New UI", preview = "Task [14]", model = "opal"}
query.value = "PROJECT ui   [14] opal"
assert(matches(chat, "Test Project"))
query.value = "unrelated"
assert(not matches(chat, nil))
print("Passed paste boundaries, UTF-8, draft isolation, folder deduplication and chat filtering")

local panel = {
	width = 660, trailing_width = 108, control_corner = 24, header_height = 78, header_gap = 12,
	sample = { unwrapped_width = 0, wrapped_height = 22, line_height = 22 },
	asking = true, approval = true, multiline = false,
}
local wide = Layout.calculate(panel, false)
assert(wide.height < 140 and wide.text.top >= panel.header_height)
assert(wide.text.right >= panel.trailing_width + wide.controls.trailing.right)
panel.width = 290
local slim = Layout.calculate(panel, false)
assert(slim.height > wide.height and slim.text.top + slim.text.height < slim.height - 32)
panel.multiline = true
panel.width = 660
panel.header_height = 148
panel.sample.wrapped_height = 88
local wrapped = Layout.calculate(panel, false)
assert(wrapped.text.top >= panel.header_height and wrapped.text.height >= 88)
assert(wrapped.text.top + wrapped.text.height < wrapped.height - 32)
print("Passed compact, narrow and multiline approval layouts")

--!strict

-- The Local model page's setup: three rows (server program, model, image file), each
-- with the files found on this PC and a Browse button, help for someone who has never
-- set up llama.cpp, Save, and then Start.

local Text = require("@ds/text")
local Button = require("@ds/button")
local Select = require("@ds/select")
local Settings = require("@ds/settings")
local banner = require("@ds/banner")

local DOWNLOAD = "https://github.com/ggml-org/llama.cpp/releases"

type Row = { label: string, help: string, placeholder: string }

local ROWS: { [string]: Row } = {
	server = {
		label = "Server program",
		help = "llama-server.exe, part of llama.cpp. To get it, download a Windows zip from the llama.cpp releases page (the address is above): with an NVIDIA graphics card, the one with \"win-cuda\" in its name and the \"cudart\" zip of the same version; with any other card, the one with \"win-vulkan\". Unzip them into one folder, such as C:\\llama, and choose llama-server.exe in it.",
		placeholder = "Choose llama-server.exe",
	},
	model = {
		label = "Model",
		help = "The model itself: a .gguf file, for example from huggingface.co. It must fit in your graphics card's memory: a file a few GB smaller than the card's memory works best, and a bigger one runs slowly or not at all. If the model comes in parts (…-00001-of-00003.gguf), keep every part in one folder and choose any of them.",
		placeholder = "Choose a .gguf model file",
	},
	mmproj = {
		label = "Image file (optional)",
		help = "Lets the model look at pictures you attach. Only some models have one: a .gguf with \"mmproj\" in its name, made for the same model. If you're not sure, leave it on None.",
		placeholder = "None (no pictures)",
	},
}

return function(setup: any, server: any)
	local M = {}

	local function found_line(kind: string): string
		if setup.scanning() then
			return "Looking on this PC…"
		end
		local n = setup.count(kind)
		if n == nil then
			return ""
		elseif n == 0 then
			return "None found on this PC: use Browse."
		elseif n == 1 then
			return "1 found on this PC."
		end
		return `{n} found on this PC.`
	end

	local function choice(kind: string): Node
		local about = ROWS[kind]
		return Settings.Row {
			label = about.label,
			description = function(): string
				local line = found_line(kind)
				return if line ~= "" then `{about.help} {line}` else about.help
			end,
			stacked = true,
			control = ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				ui.div {
					grow = 1,
					min_w = 0,
					Select {
						value = setup.chosen(kind),
						options = function(): { any }
							return setup.options(kind)
						end,
						placeholder = about.placeholder,
						size = "sm",
						w_full = true,
					},
				},
				Button {
					function(): string
						return if setup.picking() == kind then "Choosing…" else "Browse…"
					end,
					tone = "secondary",
					size = "sm",
					disabled = function(): boolean
						return setup.picking() ~= ""
					end,
					on_click = function()
						setup.pick(kind)
					end,
				},
			},
		}
	end

	local function said(get: () -> any, tone: string): Node
		return ui.show(
			function(): boolean
				return get() ~= nil
			end,
			banner.Callout {
				tone = tone :: any,
				title = function(): string
					local now = get()
					return if now then now.title else ""
				end,
				body = function(): string
					local now = get()
					return if now then now.body else ""
				end,
			}
		)
	end

	-- Shown while the files aren't set up, or while an already set-up person changes them.
	function M.form(): Node
		return ui.column {
			w_full = true,
			gap = "$space.4",
			ui.show(
				function(): boolean
					return setup.needed()
				end,
				banner.Callout {
					tone = "info",
					title = "Set up the local model",
					body = "This app runs an AI model on this PC with llama.cpp, a free program that does the work on your graphics card. Choose its server program and a model file below (and an image file if your model has one), press Save, then Start.",
				}
			),
			Text { `Download llama.cpp: {DOWNLOAD}`, style = "body", tone = "secondary" },
			said(setup.trouble, "danger"),
			Settings.Section {
				title = "Model files",
				trail = Button {
					function(): string
						return if setup.scanning() then "Looking…" else "Look again"
					end,
					tone = "ghost",
					size = "sm",
					disabled = function(): boolean
						return setup.scanning()
					end,
					on_click = function()
						setup.scan()
					end,
				},
				Settings.Group {
					choice("server"),
					choice("model"),
					choice("mmproj"),
				},
			},
			ui.show(
				function(): boolean
					return not setup.complete()
				end,
				Text { "The search stopped before it had looked everywhere. If your file isn't listed, use Browse.", style = "body", tone = "secondary" }
			),
			said(setup.refused, "danger"),
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				Button {
					function(): string
						return if setup.saving() then "Saving…" else "Save"
					end,
					tone = "primary",
					size = "sm",
					disabled = function(): boolean
						return setup.saving() or not setup.ready_to_save()
					end,
					on_click = function()
						setup.save()
					end,
				},
				ui.show(
					function(): boolean
						return setup.editing() and not setup.needed()
					end,
					Button {
						"Cancel",
						tone = "ghost",
						size = "sm",
						on_click = function()
							setup.edit(false)
						end,
					}
				),
			},
		}
	end

	-- After Save: what was saved, and the way on, which is to start the server.
	function M.saved(): Node
		return ui.show(
			function(): boolean
				return setup.saved() ~= nil
			end,
			banner.Callout {
				tone = "success",
				title = function(): string
					local now = setup.saved()
					return if now and type(now.message) == "string" then now.message else "Saved."
				end,
				body = function(): string
					local now = setup.saved()
					local notes = if now and type(now.notes) == "table" then now.notes else {}
					return table.concat(notes, " ")
				end,
				action = {
					label = "Start now",
					on_click = function()
						setup.dismiss_saved()
						local phase = server.phase_now()
						server.act(if phase == "running" or phase == "loading" then "restart" else "start")
					end,
				},
				on_dismiss = function()
					setup.dismiss_saved()
				end,
			}
		)
	end

	local function current(kind: string): Node
		return Settings.Row {
			label = ROWS[kind].label,
			description = function(): string
				local path, exists = setup.file(kind)
				if path == "" then
					return if kind == "mmproj" then "None (no pictures)" else "Not chosen"
				end
				return if exists then path else `{path} (missing)`
			end,
			truncate = true,
		}
	end

	-- For a person already set up: the files in use, and a way to change them.
	function M.current(): Node
		return Settings.Section {
			title = "Model files",
			trail = Button {
				"Change…",
				tone = "ghost",
				size = "sm",
				on_click = function()
					setup.edit(true)
				end,
			},
			Settings.Group {
				current("server"),
				current("model"),
				current("mmproj"),
			},
		}
	end

	return M
end

--!strict

local zeron = require("./zeron")("local-model")
local llamactl = require("./llamactl")(zeron)
local server = require("./model_server")(llamactl)
local sync = require("./sync")(zeron, llamactl)
local stats = require("./stats")(zeron, llamactl, server)
local setup = require("./setup")(zeron, llamactl, server, sync)
local studio = require("./studio")(zeron, llamactl, server, setup, sync)
local readout = require("./readout")(zeron, server, stats, studio)
local card = require("./card")(zeron, server, readout, setup)
local Page = require("./page")(zeron, server, llamactl, setup, studio)

local BACKGROUND_SECONDS = 60

server.on_status(function(answer: any)
	if not answer.missing then
		sync.retry()
	end
end)

zeron.page {
	id = "server",
	title = "Local model",
	icon = "bot",
	build = function(_page: any): Node
		return Page {}
	end,
}

zeron.place {
	at = "#titlebar-actions",
	after = function(): Node
		return ui.show(setup.configured, card.indicator())
	end,
}

zeron.place {
	at = card.ANCHOR,
	after = function(): Node
		return card.view()
	end,
}

stats.watch(card.showing)

zeron.every(BACKGROUND_SECONDS, function()
	llamactl.reap()
	if zeron.window(true).shown then
		server.poll()
		setup.check()
	end
end)
server.refresh()

setup.check()

zeron.tool {
	name = "local_model_status",
	run = function(_args: any): any
		return server.now()
	end,
}

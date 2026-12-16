--!strict

local zeron = require("./zeron")("local-model")
local llamactl = require("./llamactl")(zeron)
local server = require("./model_server")(llamactl)
local sync = require("./sync")(zeron, llamactl)
local stats = require("./stats")(zeron, llamactl, server)
local readout = require("./readout")(zeron, server, stats)
local card = require("./card")(zeron, server, readout)
local Page = require("./page")(zeron, server, llamactl)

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
		return card.indicator()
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
	end
end)
server.refresh()

zeron.tool {
	name = "local_model_status",
	run = function(_args: any): any
		return server.now()
	end,
}

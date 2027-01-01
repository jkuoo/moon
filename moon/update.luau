-- The main title bar and About use the same native updater. Only the
-- Windows host can mark a verified installer as ready or perform a restart.
local ds = require("@ds")
local M = {}
local release = ui.shared("moon.update", {
    supported=false, managed=false, enabled=false, busy=false, available=false,
    ready=false, restarting=false, installed="", version="", problem=false, message="",
})
M.state = release

function M.visible(): boolean
    local s = release:get()
    return s.managed and (s.ready or s.available)
end

function M.run()
    local s = release:peek()
    if not s.managed or s.busy or s.restarting then return end
    if s.ready then
        ui.invoke("moon.update_restart")
    elseif s.available and s.enabled then
        ui.invoke("moon.update_check")
    elseif s.available then
        ui.invoke("moon.update_manual")
    end
end

local installed = ""
local offered = ""
local notice: number? = nil
local problem = ""

function M.notify()
    local s = release:get()
    if not s.managed then return end
    if s.installed and s.installed ~= "" and installed ~= s.installed then
        installed = s.installed
        ds.toast.show { key="moon-installed", title="Updated to Moon " .. installed, tone="success" }
    end
    if not s.ready or s.restarting then
        if notice then ds.toast.dismiss(notice); notice=nil end
        if not s.ready then offered="" end
    elseif s.version and s.version ~= offered then
        offered = s.version
        notice = ds.toast.show {
            key="moon-ready", title="Moon " .. offered .. " is ready",
            tone="info", duration=10000,
            action={label="Restart to update", run=M.run},
        }
    end
    if s.problem and problem ~= s.message then
        problem = s.message
        ds.toast.show { title=problem, tone="warning" }
    elseif not s.problem then
        problem = ""
    end
end

function M.button(size: number): Node
    ui.effect(M.notify)
    local function label(): string
        local s = release:get()
        if s.restarting then return "Preparing to restart…" end
        if s.ready then return "Restart to update to Moon " .. (s.version or "") end
        if s.busy then return "Downloading and verifying Moon…" end
        return "Download Moon update"
    end
    return ui.show(M.visible, function(): Node
        return ds.IconButton {
            id="moon-update-button", label=label, tooltip=label, tooltip_side="bottom",
            w=size, h=size, tone="bar", on_click=M.run,
            disabled=function() return release:get().busy end,
            ds.Icon {
                name=function() return if release:get().ready then "restart" else "download" end,
                size=16, color="#49CE88",
            },
        }
    end)
end

return M

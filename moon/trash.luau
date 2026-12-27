local ds = require("@ds")
local sessions = require("@account/sessions")
local search = require("@app/screens/settings/search")
local M = { ID="trash", TITLE="Trash" }
search.index(M.ID,M.TITLE,"restore deleted chats retention days recovery",{})
local days = {}
for _, n in {7,14,30,60,90} do
    table.insert(days,{value=tostring(n),label=tostring(n).." days"})
end

function M.view(): Node
    local now = ui.use_state(os.time())
    ui.effect(function()
        ui.every(60000,function() now:set(os.time()) end)
    end)
    local rows = ui.computed(function()
        local items = sessions.trash:get()
        local out = {}
        for _,c in sessions.now:get().archived or {} do
            local item = items[c.id]
            if item then
                table.insert(out,{id=c.id,title=c.title,deadline=sessions.expires(item)})
            end
        end
        table.sort(out,function(a,b) return (a.deadline or 0) > (b.deadline or 0) end)
        return out
    end)
    return ds.Settings.Page {
        title=M.TITLE,
        description="Restore a chat to Activity before it’s permanently deleted. Expired chats are cleared while Moon is open.",
        ds.Settings.Section {
            title="Keep newly deleted chats for",
            ds.Segmented {label="Retention",value=sessions.retention,options=days,fill=true},
        },
        ds.Settings.Section {
            title="Deleted chats",
            ui.show(function() return #rows:get()==0 end,
                ui.text {"Trash is empty",color="$text.secondary",text_size="$font.size.md"}),
            ui.show(function() return #rows:get()>0 end,ds.Settings.Group {
                ui.each(rows,function(_,_,row)
                    return ds.Settings.Row {
                        label=function()
                            local name = row:get().title
                            return if name and name~="" then name else "Untitled chat"
                        end,
                        truncate=true,
                        description=function()
                            local at=row:get().deadline
                            if not at then return "No expiry date" end
                            local left=math.ceil((at-now:get())/86400)
                            if left<=0 then return "Pending cleanup" end
                            return if left==1 then "Less than a day left" else tostring(left).." days left"
                        end,
                        control=ds.Button {"Restore",size="sm",tone="secondary",on_click=function()
                            sessions.restore(row:peek().id)
                        end},
                    }
                end,{w_full=true,direction="column",key=function(r) return r.id end}),
            }),
        },
    }
end
return M

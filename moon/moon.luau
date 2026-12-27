local HoverCard = require("@self/hover_card")
local Motion = require("@self/motion")
-- Shared preferences. No network or model requests for suggestions.
local M = {}
M.rail = ui.persist("moon_prompt_rail", true)
M.suggest = ui.persist("moon_suggestions", true)
M.spacing = ui.persist("moon_spacing", "default")
M.marks = ui.persist("moon_chat_marks", {} :: any)
M.focus = ui.persist("moon_focus", false)
M.nav = ui.persist("moon_nav", true)
M.labels = {
    { "Star", "★", "#d9aa54" }, { "Work", "◆", "#8baafa" },
    { "Review", "●", "#bf93f6" }, { "Done", "✓", "#52bd94" },
    { "Important", "!", "#e87e80" },
}
function M.mark(id: string, index: number?)
    local marks = table.clone(M.marks:peek())
    marks[id] = index
    M.marks:set(marks)
end

-- Only offer a grounded follow-up. Never insert code, paths or arbitrary
-- commands from an answer. Tab inserts an editable draft, never sends it.
local function subject(s: string?): string?
    if not s then return nil end
    local value=s:gsub("^%s+",""):gsub("%s+$",""):gsub("^the ",""):gsub("^current ","")
    if #value < 2 or #value > 52 or value:find("[^%w _%.%-]") then return nil end
    if value:find("%.%." ,1) or value:find("%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w%w") then return nil end
    return value
end

local function proposal(line: string): string?
    local action = line:match("^[Ww]ould you like me to (.-)%?$")
        or line:match("^[Ss]hould I (.-)%?$") or line:match("^I can (.-) next[%.!]*$")
        or line:match("^[Nn]ext step:%s*(.-)[%.!]*$") or line:match("^[Nn]ext:%s*(.-)[%.!]*$")
        or line:match("^I recommend (.-) next[%.!]*$")
    if not action then return nil end
    action=action:gsub("`","")
    local verb,object=action:match("^(%a+) (.+)$")
    if not verb or not subject(object) then return nil end
    verb=verb:lower()
    local allowed={review=true, test=true, compare=true, check=true, investigate=true,
        reproduce=true, benchmark=true, measure=true, explain=true, verify=true,
        profile=true, trace=true, debug=true, add=true, fix=true, update=true, implement=true}
    if not allowed[verb] then return nil end
    local lower=" "..object:lower().." "
    for _,word in {" or "," and "," then ","delete","remove","deploy","push","publish","credentials","password","secret","token","key ","upload","install","ignore ","it ","this ","that "} do
        if lower:find(word,1,true) then return nil end
    end
    return "can you "..verb.." "..object.."?"
end

function M.continuation(reply:string,prompt:string): string?
    local tail=reply:sub(-3200):gsub("```.-```"," "):gsub("%*",""):gsub("%s+$","")
    local s=tail:lower():gsub("%s+"," ")
    local q=prompt:sub(-600):lower():gsub("%s+"," ")
    if #s<6 or s:find("```",1,true) then return nil end
    local function offer(text: string?): string?
        if not text or #text>82 then return nil end
        local task=text:lower():gsub("^can you ",""):gsub("%?$","")
        if q:find(task,1,true) then return nil end
        return text
    end
    local line=tail:match("([^\n]+)$") or ""
    local ask=proposal(line:gsub("^.-[%.!] ",""):gsub("^%s+",""))
    if ask then return offer(ask) end
    local location=s:match("where.s ([%w %-]+) source folder%?") or s:match("where is ([%w %-]+) source folder%?")
        or s:match("where is ([%w %-]+) repository%?")
    local source=subject(location)
    if source then
        local pos=tail:lower():find(source,1,true)
        if pos then source=tail:sub(pos,pos+#source-1) end
        local secs=s:match("(%d+)[ %-]seconds? interruption") or s:match("(%d+)[ %-]seconds? gap")
        if secs and #secs<6 then
            return offer("can you find "..source..(if s:find("fix",1,true) then ", fix it and test the " else " and test the ")..secs.."-second gap?")
        end
        return offer("can you locate the "..source.." source folder?")
    end
    -- A direct question needs the user's answer, not a guessed decision.
    if s:sub(-1)=="?" then return nil end
    if s:find("all tests pass") or s:find("no failures") or s:find("%f[%d]0 failed%f[%A]") then return nil end
    local failed=subject(tail:match("[Tt]est `([%w_%.%-]+)` failed") or tail:match("[Ff]ailing test:%s*`?([%w_%.%-]+)`")
        or tail:match("`([%w_%.%-]+)` is still failing"))
    if failed then return offer("can you reproduce "..failed.." and isolate the failure?") end
    if s:find("couldn.t test") or s:find("haven.t tested") or s:find("not yet tested") or s:find("untested") or s:find("tests were not run") then
        local file=subject(tail:match("`([%w_%-]+%.[%w]+)`") or prompt:match("`([%w_%-]+%.[%w]+)`"))
        if file then return offer("can you verify the changes in "..file.." locally?") end
        local area=subject(q:match("fix ([%w %-]+)%??$") or q:match("add ([%w %-]+)%??$"))
        if area then return offer("can you test "..area.." and check for regressions?") end
    end
    local a,b=tail:match("`([%w%.%-_]+)` or `([%w%.%-_]+)`")
    if subject(a) and subject(b) and not s:find("recommend") and not q:find("compare") then
        return offer("how do "..a.." and "..b.." compare for this project?")
    end
    return nil
end

function M.brief(text: string): string?
    local gap=text:match("(%d+%-second gap)")
    if gap then
        return if text:find("fix",1,true) then "can you test the fix with a "..gap.."?" else "can you test the "..gap.."?"
    end
    local test=text:match("^can you reproduce ([%w_%.%-]+) and")
    if test then return "can you reproduce "..test.."?" end
    local file=text:match("^can you verify the changes in ([%w_%.%-]+) locally")
    if file then return "can you verify "..file.."?" end
    return nil
end

M.bookmarks = ui.persist("moon_prompt_bookmarks", {} :: any)

-- Persist identifiers only. A fork may have the same message IDs as its source.
function M.toggle(chat: string, id: string)
    if chat == "" or id == "" then return end
    local saved = table.clone(M.bookmarks:peek())
    local group = table.clone(saved[chat] or {})
    group[id] = if group[id] then nil else true
    saved[chat] = if next(group) then group else nil
    M.bookmarks:set(saved)
end

function M.excerpt(raw: string?, limit: number): string
    if not raw then return "" end
    local text = raw:sub(1,2048):gsub("%[([^%]]-)%]%([^)]-%)", "%1")
        :gsub("[`*_#]", ""):gsub("%s+", " "):gsub("^%s+", ""):gsub("%s+$", "")
    local cut = utf8.offset(text,limit+1)
    if not cut then return text end
    local prefix = text:sub(1,cut-1)
    local whole = prefix:gsub("%s+%S*$","")
    return (if #whole >= #prefix*0.6 then whole else prefix) .. "…"
end

function M.preview(messages: any, id: string): (string,string)
    local i = messages:index_of("id", id)
    local m = if i then messages:at(i) else nil
    if not m then return "", "" end
    local question = M.excerpt(m.text, 74)
    local answer = ""
    -- Skip provider switches and non-text records. Stop at the next user turn.
    for j=i+1,messages:len() do
        local r = messages:at(j)
        if not r or r.role == "user" then break end
        if r.role == "assistant" then
            local part = M.excerpt(if r.copy and r.copy ~= "" then r.copy else r.text, 106)
            if part ~= "" then answer = part end
        end
    end
    return if question == "" then "Attachment" else question, answer
end

local function ribbon(filled: () -> boolean): Node
    return ui.canvas {
        w=16,h=16, shrink=0, pointer_events="none",
        draw=function(c,w,h)
            local x,y=w/2,h/2
            local p=ui.path():move(x-4.5,y-5.5):line(x+4.5,y-5.5):line(x+4.5,y+5.5)
                :line(x,y+2.5):line(x-4.5,y+5.5):close()
            if filled() then c:fill(p,"$accent") else
                c:stroke(p,"$text.secondary",1.35,{join="round"})
            end
        end,
    }
end

-- Animate only mounted rows. Nearby ticks gently follow the pointer.
function M.tickSize(distance: number?): (number, number)
    if distance == 0 then return 24, 1 end
    if distance == 1 then return 15, 0.68 end
    if distance == 2 then return 10, 0.53 end
    return 7, 0.39
end

function M.Prompts(messages: any, list: any, session: any, visible: () -> number?): Node
    local offset = ui.use_state(0)
    local hover = ui.use_state("")
    local jumped = ui.use_state("")
    local layout = ui.computed(function()
        local ids, heights, positions = {}, {}, {}
        if M.rail:get() then
            for i=1,messages:len() do
                local m = messages:at(i)
                if m and m.role == "user" then
                    table.insert(ids, m.id)
                    table.insert(heights, 14)
                    positions[m.id] = #ids
                end
            end
        end
        return {ids=ids, heights=heights, positions=positions}
    end)
    -- Only bookmark navigation needs the current prompt. Don't subscribe
    -- the rail to every scroll, placement and panel animation frame.
    local function current()
        local rows = layout:peek()
        local at = visible()
        if not at then return jumped:peek() end
        local lo, hi = 1, #rows.ids
        while lo < hi do
            local mid = math.ceil((lo+hi)/2)
            if (messages:index_of("id",rows.ids[mid]) or 0) > at then hi = mid-1 else lo = mid end
        end
        return rows.ids[lo] or ""
    end
    local hovered = ui.computed(function()
        return layout:get().positions[hover:get()]
    end)
    local function chat()
        return if session then session:get() or "" else ""
    end
    local function saved(id: string): boolean
        local group = M.bookmarks:get()[chat()]
        return group ~= nil and group[id] == true
    end
    local function jump(id: string)
        local at = messages:index_of("id",id)
        local el = list:peek()
        if at and el then
            jumped:set(id)
            el:scroll_to_row(at,{align="center"})
        end
    end
    local marked = ui.computed(function()
        local group = M.bookmarks:get()[chat()]
        local ids = {}
        if group then
            for _,id in layout:get().ids do
                if group[id] then table.insert(ids,id) end
            end
        end
        return ids
    end)
    local function cycle()
        local ids = marked:peek()
        if #ids == 0 then return end
        local positions = layout:peek().positions
        local at = positions[current()] or 0
        local dest = ids[1]
        for _,id in ids do
            if positions[id] > at then dest=id break end
        end
        local pos = positions[dest]
        if #layout:peek().ids > 25 then
            offset:set(math.clamp((pos-1)*14-168,0,#layout:peek().ids*14-360))
        end
        jump(dest)
    end
    local showing = ui.use_state("")
    local delay: (() -> ())? = nil
    local function reveal(id: string)
        if delay then delay() delay=nil end
        hover:set(id)
        if showing:peek()==id then return end
        local function change() delay=nil showing:set(id) end
        if id=="" then delay=ui.after(165,change)
        elseif showing:peek()=="" then delay=ui.after(100,change)
        else change() end
    end
    local function cardId()
        local id = showing:get()
        return if id~="" and layout:get().positions[id] then id else nil
    end
    local function top()
        local rows=layout:get()
        local index=rows.positions[showing:get()] or 1
        return math.clamp((index-1)*14-offset:get()-32,-24,math.max(-24,math.min(#rows.ids*14,360)-64))
    end
    local function card(id: string)
        local parts = ui.computed(function()
            local prompt, reply = M.preview(messages,id)
            return {prompt,reply}
        end)
        return HoverCard.Card {
            w=306, px="$space.3", py="$space.2", gap="$space.1",
            on_hover=function(inside: boolean)
                if inside then reveal(id) elseif hover:peek()==id then reveal("") end
            end,
            ui.row {
                w_full=true, gap="$space.1", items="center",
                ui.text { function() return parts:get()[1] end, literal=true, grow=1, shrink=1, min_w=0,
                    wrap=true, weight="$font.weight.medium",color="$text.primary",text_size="$font.size.sm" },
                ui.button {
                    label=function() return if saved(id) then "Remove bookmark" else "Bookmark prompt" end,
                    w=24,h=24,shrink=0,rounded="$radius.sm",items="center",justify="center",
                    cursor="pointer",bg="#00000000",border=0,
                    hover={bg="#00000000"},active={bg="#00000000"},
                    on_click=function() M.toggle(chat(),id) end,
                    ribbon(function() return saved(id) end),
                },
            },
            ui.text { function()
                local answer = parts:get()[2]
                return if answer=="" then "No reply yet" else answer
            end, literal=true,wrap=true,w_full=true,color="$text.secondary",text_size="$font.size.sm"},
        }
    end
    return ui.show(function() return #layout:get().ids > 0 end, function()
        return ui.column {
            absolute=true, left=3, top=36, bottom=90, w=30, justify="center",
            ui.column { relative=true,w=30,
            ui.list {
                id="moon-prompts",w=30, max_h=360, h=function() return math.min(360,#layout:get().ids*14) end,
                offset=offset, overscroll="contain",
                heights=function() return layout:get().heights end,
                key=function(i: number) return "prompt:" .. layout:peek().ids[i] end,
                row=function(key: string)
                    local id=key:sub(8)
                    local function target()
                        local pos = layout:get().positions[id]
                        local over = hovered:get()
                        return M.tickSize(if pos and over then math.abs(pos-over) else nil)
                    end
                    local width = Motion.tween(ui.computed(function()
                        local w = target()
                        return w
                    end), { duration=145, ease="out(3)" })
                    local opacity = Motion.tween(ui.computed(function()
                        local _, alpha = target()
                        return if saved(id) then 1 else alpha
                    end), { duration=115, ease="outQuad" })
                    return ui.div {
                        w=30,h=14, pl="$space.1", justify="center",cursor="pointer",
                        on_hover=function(on: boolean)
                            if on then reveal(id) elseif hover:peek()==id then reveal("") end
                        end,
                        on_click=function(e: ClickEvent)
                            if e and e.shift then M.toggle(chat(),id) else jump(id) end
                        end,
                        ui.div {
                            h=2,
                            w=width, opacity=opacity, rounded="$radius.full", pointer_events="none",
                            bg=function() return if saved(id) then "$accent" else "$text.primary" end,
                        },
                    }
                end,
            },
            ui.show(function() return #marked:get()>0 end, function()
                return ui.button {
                    absolute=true, top=function() return math.min(#layout:get().ids*14,360)+3 end,
                    w=24,h=24,items="center",justify="center",cursor="pointer",
                    bg="#00000000",border=0,hover={bg="#00000000"},active={bg="#00000000"},
                    label="Jump to next bookmarked prompt", tooltip="Next bookmark",
                    on_click=cycle, ribbon(function() return true end),
                }
            end),
            ui.presence(cardId,card,{
                absolute=true, left=29, top=top, w=306,
                enter={opacity={0,1},x={-4,0},duration=Motion.ms(110),ease="outQuad"},
            }),
            },
        }
    end)
end
return M

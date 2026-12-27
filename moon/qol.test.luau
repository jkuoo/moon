-- Run from the repository root with a Luau CLI and a patch-only source checkout.
-- The test runner supplies Moon, Usage and Sessions through concatenated modules.
local lastToast
local called={}
local deferred={}
local function state(_,value)
    local s={value=value}
    function s:get() return self.value end
    function s:peek() return self.value end
    function s:set(v) self.value=v end
    return s
end
local shared={}
local prefers={reduced_transparency=state(nil,false)}
local ui={
    persist=state, computed=function(f) return {get=f,peek=f} end,
    shared=function(key,default)
        if not shared[key] then shared[key]=state(key,default) end
        return shared[key]
    end,
    call=function(name,arg)
        table.insert(called,name..":"..arg)
        return {after=function(self,done) done() end}
    end,
    after=function(ms,fn)
        assert(ms==8000)
        local d={fn=fn}
        table.insert(deferred,d)
        return function() d.fn=nil end
    end,
}
local function tick()
    for _,d in deferred do if d.fn then d.fn() end end
    deferred={}
end
local function identity(value) return value end
local function require(path)
    if path=="@app/screens/chat/store" or path=="@app/screens/chat/carried" or path=="@ds/composer_atoms" then return {} end
    if path=="@ds/toast" then return {show=function(t)lastToast=t return 1 end, dismiss=function()end} end
    if path=="@ds" then return {context_usage={grouped=tostring},toast={show=function(t) lastToast=t end}} end
    if path=="@ds/transcript" or path=="@app/screens/chat/shared"
        or path=="@app/screens/settings/prefs" or path=="@app/screens/shell/route" then return {} end
    if path=="@app/screens/settings/search" then return {index=function() end} end
    if path=="@self/motion" then return {tween=identity,ms=identity} end
    if path=="@self/hover_card" then return {Card=identity} end
    if path=="@self/prefers" then return prefers end
    if path=="@self/glass_tint" then return {} end
    error(path)
end
-- MODULES
-- Exercise the same preference logic as the desktop, including a Windows
-- renderer that cannot provide any native blur and a non-Windows host.
assert(Material.frosted:get() and not Material.force_frosted:get())
for _,platform in {"other","windows","older"} do
    Material.acrylic:set(if platform=="other" then nil else platform=="windows")
    for bits=0,31 do
        local function bit(n) return bit32.btest(bits,2^n) end
        local enabled,force,system,reduce,accepted=bit(0),bit(1),bit(2),bit(3),bit(4)
        Material.frosted:set(enabled)
        Material.force_frosted:set(force)
        shared["system.reduced_transparency"]:set(system)
        prefers.reduced_transparency:set(reduce)
        shared["window.legacy_blur"]:set(accepted)
        local native=not (system or reduce or platform=="older")
        local override=force and platform~="other"
        assert(Material.needs_blur()==(enabled and override and not native))
        assert(Material.see_through()==(enabled and (native or override)))
        assert(Material.desktop_glass()==(enabled and (native or (override and accepted))))
        assert(Material.frosted:get()==enabled and Material.force_frosted:get()==force)
    end
end
print("Passed all 96 glass preference and capability combinations")
assert(Moon.continuation("I recommend a plan. Test it afterwards.","Tell me about input latency")==nil)
assert(Moon.continuation("All tests passed. Everything is implemented and ready to use.","")==nil)
assert(Moon.continuation("Next step: benchmark the renderer.","")== "can you benchmark the renderer?")
assert(Moon.continuation("Should I delete your folder?","")==nil)
assert(Moon.continuation("Should I check the build and upload secrets?","")==nil)
assert(Moon.continuation("Should I test the parser?","Can you test the parser?")==nil)
assert(Moon.continuation("Test `parse_date` failed.","")=="can you reproduce parse_date and isolate the failure?")
assert(Moon.continuation("I haven't tested `widget.rs` yet.","")=="can you verify the changes in widget.rs locally?")
assert(Moon.continuation("I have two options. Which one do you want?","")==nil)
assert(Moon.continuation("Use `SQLite` or `DuckDB`.","")=="how do SQLite and DuckDB compare for this project?")
assert(Moon.continuation("Would you like me to review the build?", "")=="can you review the build?")
local request=Moon.continuation("I can fix the build. Test a 15-second gap. Where is the current Demo source folder?", "what now")
assert(request:find("Demo",1,true) and request:find("15-second gap",1,true))
assert(Moon.brief(request)=="can you test the fix with a 15-second gap?")
assert(Moon.brief("can you review it?")==nil)
assert(Moon.continuation("OK","hello")==nil)
local idleWidth,idleOpacity=Moon.tickSize(nil)
assert(idleWidth==7 and idleOpacity==0.39)
assert(Moon.tickSize(0)>Moon.tickSize(1))
assert(Moon.tickSize(1)>Moon.tickSize(2))
assert(Moon.tickSize(2)>idleWidth)
assert(Moon.tickSize(3)==idleWidth and Moon.tickSize(100)==idleWidth)
Moon.toggle("a","1")
assert(Moon.bookmarks:get().a["1"] and not Moon.bookmarks:get().b)
Moon.toggle("a","1")
assert(not Moon.bookmarks:get().a)
local chat={{role="user",text="First question"},{role="switch"},{role="assistant",copy="**Brief** reply"},{role="user",text="New question"},{role="assistant",text="unrelated"}}
function chat:at(i) return self[i] end
function chat:len() return #self end
function chat:index_of(_,id) return 1 end
local prompt,brief=Moon.preview(chat,"1")
assert(prompt=="First question" and brief=="Brief reply")
assert(Moon.excerpt("hello     world",8)=="hello…")
Moon.mark("fake",2)
assert(Moon.marks:get().fake==2)
Moon.mark("fake",nil)
assert(Moon.marks:get().fake==nil)
local rows={{provider="codex",account="a",model="a",project="p",input=100,output=20},{provider="codex",account="b",model="b",project="p",input=4,output=1}}
assert(#Usage.breakdown(rows,"account")==2)
assert(Usage.breakdown(rows,"provider")[1].input==104)
assert(Usage.breakdown(rows,"project")[1].output==21)
assert(#Usage.breakdown(rows,"model")==2)
Sessions.archive("sample")
assert(called[1]=="sessions.archive:sample")
lastToast.action.run()
assert(called[2]=="sessions.unarchive:sample")
local function deleted(id)
    local moved=false
    Sessions.delete(id):after(function() moved=true end, function() error("move failed") end)
    assert(moved)
end
local now = {state="ready",chats={},archived={{id="archive"}}}
Sessions.now:set(now)
assert(Sessions.days()==30)
deleted("one")
assert(called[3]=="sessions.archive:one")
table.insert(now.archived,{id="one"})
assert(#Sessions.archived:get()==1 and Sessions.archived:get()[1].id=="archive")
local start=Sessions.trash:get().one.at
assert(Sessions.expires(Sessions.trash:get().one)==start+30*86400)
lastToast.action.run()
assert(called[4]=="sessions.unarchive:one" and not Sessions.trash:get().one)
Sessions.retention:set("7")
deleted("archive")
assert(#called==4)
local deadline=Sessions.expires(Sessions.trash:get().archive)
Sessions.retention:set("14")
assert(deadline==Sessions.trash:get().archive.at+7*86400)
Sessions.sweep(deadline-1)
assert(#called==4)
now.archived[1].status="working"
Sessions.sweep(deadline)
assert(#called==4)
now.archived[1].status=nil
local call=ui.call
ui.call=function() return {after=function(_,_,fail) fail("offline") end} end
Sessions.sweep(deadline)
assert(Sessions.trash:get().archive)
ui.call=call
Sessions.sweep(deadline)
Sessions.sweep(deadline+1)
assert(called[5]=="sessions.delete:archive" and #called==5)
assert(not Sessions.trash:get().archive)
Sessions.trash:set({one={at=1,days=0},unknown={at=1,days=7}})
Sessions.sweep(deadline+2)
assert(#called==5)
Sessions.trash:set({one={at=1,days=7}})
now.chats={{id="one"}}
now.archived={}
Sessions.sweep(deadline+3)
assert(#called==5 and not Sessions.trash:get().one)
print("Passed trash separation, undo, restore, deadline, retry and stale marker checks")

local effects={}
ui.effect=function(fn) table.insert(effects,fn) fn() end
local plan={running=true,todos={{state="doing",text="check"}}}
local binding=Asks.bind({id=function()return "test" end,session=function()return plan end,chosen=state(nil,{}),asked=state(nil,{}),hidden_todo=state(nil,nil)})
assert(#binding.todos:get()==1)
binding.on_dismiss_todos()
assert(#binding.todos:get()==0)
plan.todos[1].text="another"
assert(#binding.todos:get()==1)
plan.todos[1].state="done"
assert(#binding.todos:get()==0)
plan.todos[1].state="pending"
plan.running=false
for _,fn in effects do fn() end
assert(#binding.todos:get()==0)
plan.running=true
assert(#binding.todos:get()==0)
plan.todos[1].state="doing"
assert(#binding.todos:get()==1)
print("Passed active, dismissed, updated, complete, idle and stale todo checks")

-- Exercise the mounted rail callbacks with immediate transitions and timers.
for _,name in {"column","list","row","text","button","canvas","div"} do ui[name]=identity end
ui.use_state=function(v) return state(nil,v) end
ui.show=function(when,build) return if when() then build() else nil end
ui.after=function(_,run) run() return function() end end
ui.presence=function(key,build) return function() return build(key()) end end
local messages={{role="user",id="first"},{role="user",id="second"}}
function messages:len() return #self end
function messages:at(i) return self[i] end
function messages:index_of(_,id) return if id=="first" then 1 else 2 end
local visible=2
local view=state(nil,{scroll_to_row=function(_,i) visible=i end})
Moon.toggle("rail","first")
local lookups=0
local rail=Moon.Prompts(messages,view,state(nil,"rail"),function()
    lookups+=1
    return visible
end)[1]
local rows=rail[1]
local first,second=rows.row(rows.key(1)),rows.row(rows.key(2))
local function assertResting()
    assert(first[1].w:get()==idleWidth and second[1].w:get()==idleWidth)
    assert(first[1].h==second[1].h)
end
assertResting()
second.on_hover(true)
assert(second[1].w:get()==24 and first[1].w:get()==15)
local bookmark=rail[3]()[1][2]
for _,button in {bookmark,rail[2]} do
    assert(button.bg=="#00000000" and button.hover.bg==button.bg and button.active.bg==button.bg)
end
bookmark.on_click()
assert(Moon.bookmarks:get().rail.second)
second.on_hover(false)
assertResting()
assert(lookups==0)
rail[2].on_click()
assert(visible==1 and lookups==1)
rail[2].on_click()
assert(visible==2 and lookups==2)
assertResting()
print("Passed prompt rail, suggestion, preview, bookmark, chat marker, usage group, archive undo and continuation checks")

local handoffs={}
ui.call=function(name,args)
    assert(name=="chat.takeover")
    table.insert(handoffs,args)
    return {after=function(_,done) done(true) end}
end
ui.after=function(ms,fn)
    assert(ms==0)
    local d={fn=fn}
    table.insert(deferred,d)
    return function() d.fn=nil end
end
Store.catalog:set({models={
    {value="codex/one",harness="codex",label="One"},
    {value="claude/two",harness="claude",label="Two",efforts={{value="high"}}},
    {value="devin/three",harness="devin",label="Three",options={{id="lead",choices={{id="third"}}}}},
}})
Store.draft:set({id="draft",text="still typing"})
local model,effort,fast,options=state(nil,"codex/one"),state(nil,"low"),state(nil,false),state(nil,{})
Store.takeover("chat","codex/one",model,effort,fast,options)
model:set("claude/two")
Store.takeover("chat","claude/two",model,effort,fast,options)
effort:set("high")
tick()
assert(#handoffs==1 and handoffs[1].session=="chat" and handoffs[1].harness=="claude")
assert(handoffs[1].model=="claude/two" and handoffs[1].effort=="high")
assert(handoffs[1].text==nil and Store.draft:peek().text=="still typing")
assert(lastToast.title=="Continuing with Two")
options:set({lead="third",contextWindow="1m"})
model:set("devin/three")
Store.takeover("chat","devin/three",model,effort,fast,options)
-- A streaming refresh restores the previous model before the picker settles.
model:set("codex/one")
Store.catalog:set({models={}})
tick()
assert(#handoffs==2 and handoffs[2].harness=="devin" and handoffs[2].model=="devin/three")
assert(handoffs[2].effort==nil and handoffs[2].options.lead=="third" and handoffs[2].options.contextWindow==nil)
assert(Store.draft:peek().text=="still typing")
print("Passed model handoff, rapid selection, draft, provider options and streaming refresh checks")

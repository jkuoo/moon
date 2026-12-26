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
    if path=="@ds/toast" then return {show=function(t)lastToast=t return 1 end, dismiss=function()end} end
    if path=="@ds" then return {context_usage={grouped=tostring}} end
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
assert(Moon.continuation("I recommend a plan. Test it afterwards.","Tell me about input latency")=="can you walk me through the first step for input latency?")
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
local before=#called
Sessions.delete("one")
Sessions.delete("two")
assert(#called==before)
lastToast.action.run()
tick()
assert(#called==before)
Sessions.delete("three")
assert(#called==before)
tick()
assert(called[3]=="sessions.delete:three")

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
print("Passed prompt rail, suggestion, preview, bookmark, chat marker, usage group, archive undo, delete undo and expiry checks")

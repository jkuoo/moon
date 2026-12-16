--!strict

export type Point = { x: number, y: number }
export type Size = { w: number, h: number }
export type Room = { w: number?, h: number?, margin: number, top: number }

local M = {}

local function whole(n: number): number
	return math.floor(n + 0.5)
end

function M.point(value: any): Point?
	if type(value) ~= "table" then
		return nil
	end
	local x, y = value.x, value.y
	if type(x) ~= "number" or type(y) ~= "number" or x ~= x or y ~= y then
		return nil
	end
	return { x = x, y = y }
end

function M.clamp(at: Point, card: Size, room: Room): Point
	local x, y = math.max(room.margin, at.x), at.y
	if room.w then
		x = math.min(x, room.w - card.w - room.margin)
	end
	if room.h then
		y = math.min(y, room.h - card.h - room.margin)
	end
	return { x = whole(x), y = whole(math.max(room.top, y)) }
end

function M.corner(card: Size, room: Room): Point
	local x = if room.w then room.w - card.w - room.margin else room.margin
	return M.clamp({ x = x, y = room.top }, card, room)
end

function M.shown(at: Point?, card: Size, room: Room): Point
	if at then
		return M.clamp(at, card, room)
	end
	return M.corner(card, room)
end

function M.dragged(from: Point, press: Point, pointer: Point, card: Size, room: Room): Point
	return M.clamp({ x = from.x + pointer.x - press.x, y = from.y + pointer.y - press.y }, card, room)
end

function M.nudged(from: Point, dx: number, dy: number, card: Size, room: Room): Point
	return M.clamp({ x = from.x + dx, y = from.y + dy }, card, room)
end

function M.same(a: Point, b: Point): boolean
	return a.x == b.x and a.y == b.y
end

return M

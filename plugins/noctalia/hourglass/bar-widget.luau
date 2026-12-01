--!nonstrict
-- Hourglass bar widget: phase glyph + "m:ss · k/N".
-- click = open Hourglass · right-click = start/pause · middle-click = mini timer

local common = require("./common.luau")

local function render()
	local st = common.readStatus()
	if not st then
		common.ensureDaemon()
		barWidget.setGlyph("hourglass")
		barWidget.setText("offline")
		barWidget.setColor("on_surface", "script")
		barWidget.setTooltip("Hourglass daemon offline — click to start")
		return
	end

	local rem = common.remaining(st, math.floor(noctalia.nowMs() / 1000))
	local color = "primary"
	if st.state == "paused" then
		color = "on_surface"
	elseif st.state == "pending" and st.phase == "hourglass" then
		color = "on_surface"
	elseif st.phase ~= "hourglass" then
		color = "secondary"
	end

	barWidget.setGlyph(common.phaseGlyph(st))
	barWidget.setColor(color, "script")
	barWidget.setText(string.format("%s · %d/%d", common.fmt(rem), st.cycleProgress, st.cycleLength))
	barWidget.setTooltip({
		{ key = "Phase", value = common.phaseName(st) .. (st.state == "paused" and " (paused)" or "") },
		{ key = "Title", value = st.title ~= "" and st.title or "—" },
		{ key = "Tag", value = st.tag ~= "" and st.tag or "—" },
		{ key = "Click", value = "Open Hourglass" },
		{ key = "Right-click", value = "Start / pause" },
		{ key = "Middle-click", value = "Mini timer" },
	})
end

function update()
	render()
end

function onClick()
	common.run({ "open" }, render)
end

function onRightClick()
	common.run({ "toggle" }, render)
end

function onMiddleClick()
	common.run({ "mini" }, render)
end

noctalia.setUpdateInterval(1000)
render()

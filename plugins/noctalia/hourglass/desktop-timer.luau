--!nonstrict
-- Hourglass desktop widget: ambient timer surface (§12) — big countdown,
-- phase, cycle position, Start/Pause and Skip.

local common = require("./common.luau")

local function render()
	local st = common.readStatus()
	if not st then
		common.ensureDaemon()
		desktopWidget.render(ui.column({ gap = 8, align = "center" }, {
			ui.glyph({ name = "hourglass", size = 24, color = "secondary" }),
			ui.label({ text = "Hourglass daemon offline", fontSize = 13, color = "secondary" }),
		}))
		return
	end

	local rem = common.remaining(st, math.floor(noctalia.nowMs() / 1000))
	local subtitle
	if st.title ~= "" then
		subtitle = st.title
	else
		subtitle = string.format("Hourglass %d of %d", st.cycleProgress, st.cycleLength)
	end
	if st.tag ~= "" then
		subtitle = subtitle .. "  ·  " .. st.tag
	end

	local toggleGlyph = (st.state == "running") and "player-pause" or "player-play"
	local toggleText = (st.state == "running") and "Pause" or (st.state == "paused" and "Resume" or "Start")

	desktopWidget.render(ui.column({ gap = 10, align = "center" }, {
		ui.row({ gap = 6, align = "center" }, {
			ui.glyph({ name = common.phaseGlyph(st), size = 16, color = "secondary" }),
			ui.label({
				text = common.phaseName(st) .. (st.state == "paused" and " · paused" or ""),
				fontSize = 13,
				color = "secondary",
			}),
		}),
		ui.label({ text = common.fmt(rem), fontSize = 48, fontWeight = "bold" }),
		ui.label({ text = subtitle, fontSize = 12, color = "on_surface" }),
		ui.row({ gap = 8, align = "center" }, {
			ui.button({
				glyph = toggleGlyph,
				text = toggleText,
				variant = "primary",
				controlSize = "sm",
				onClick = "onToggle",
			}),
			ui.button({
				glyph = "player-skip-forward",
				text = st.phase ~= "hourglass" and "Skip break" or "Skip",
				variant = "default",
				controlSize = "sm",
				onClick = "onSkip",
			}),
		}),
	}))
end

function update()
	render()
end

function onToggle()
	common.run({ "toggle" }, render)
end

function onSkip()
	common.run({ "skip" }, render)
end

desktopWidget.setWantsSecondTicks(true)
render()

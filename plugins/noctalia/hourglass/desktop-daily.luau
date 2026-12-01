--!nonstrict
-- Hourglass desktop widget: Daily Statistics + Daily Quote (§12), both
-- derived from core data through the hourglass CLI.

local common = require("./common.luau")

local stats = nil
local quote = nil

local function render()
	desktopWidget.render(ui.column({ gap = 8, align = "start", minWidth = 220 }, {
		ui.label({ text = "Today", fontSize = 13, fontWeight = "bold", color = "secondary" }),
		ui.row({ gap = 12, align = "center" }, {
			ui.row({ gap = 5, align = "center" }, {
				ui.glyph({ name = "hourglass", size = 15, color = "primary" }),
				ui.label({
					text = stats and tostring(stats.hourglasses or 0) or "—",
					fontSize = 16,
					fontWeight = "bold",
				}),
				ui.label({ text = "hourglasses", fontSize = 12, color = "secondary" }),
			}),
			ui.row({ gap = 5, align = "center" }, {
				ui.glyph({ name = "clock", size = 15, color = "primary" }),
				ui.label({
					text = stats and common.fmtDuration(stats.focusSeconds or 0) or "—",
					fontSize = 16,
					fontWeight = "bold",
				}),
			}),
			ui.row({ gap = 5, align = "center" }, {
				ui.glyph({ name = "flame", size = 15, color = "primary" }),
				ui.label({
					text = stats and tostring(stats.streak or 0) or "—",
					fontSize = 16,
					fontWeight = "bold",
				}),
				ui.label({ text = "day streak", fontSize = 12, color = "secondary" }),
			}),
		}),
		ui.separator({ spacing = 2 }),
		quote and ui.markdown({ text = string.format("*%s*\n— %s", quote.text, quote.author) })
			or ui.label({ text = "…", fontSize = 12, color = "secondary" }),
	}))
end

local function refreshData()
	common.run({ "today-stats" }, function(result)
		if result.exitCode == 0 then
			local ok, decoded = pcall(noctalia.json.decode, result.stdout)
			if ok and type(decoded) == "table" then
				stats = decoded
				render()
			end
		end
	end)
	common.run({ "quote" }, function(result)
		if result.exitCode == 0 then
			local ok, decoded = pcall(noctalia.json.decode, result.stdout)
			if ok and type(decoded) == "table" then
				quote = decoded
				render()
			end
		end
	end)
end

function update()
	render()
	refreshData()
end

noctalia.setUpdateInterval(30000)
render()
refreshData()

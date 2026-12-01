--!nonstrict
-- Shared helpers for Hourglass entries: status-file access with PID liveness
-- check, background daemon auto-start, CLI calls, and formatting.

local M = {}

local lastSpawnAttemptMs = 0

function M.statusPath()
	local p = noctalia.getConfig("status_path")
	if p and p ~= "" then
		return p
	end
	local rt = noctalia.getenv("XDG_RUNTIME_DIR")
	if rt then
		return rt .. "/hourglass/status.json"
	end
	return nil
end

function M.hourglassBin()
	local cfg = noctalia.getConfig("hourglass_bin")
	if cfg and cfg ~= "" then
		return cfg
	end
	if noctalia.commandExists("hourglass") then
		return "hourglass"
	end
	local p = noctalia.expandPath("~/.local/bin/hourglass")
	if noctalia.fileExists(p) then
		return p
	end
	return "hourglass"
end

-- Run an hourglass CLI subcommand; argv form avoids shell quoting issues.
function M.run(args, cb)
	local argv = { M.hourglassBin() }
	for _, a in ipairs(args) do
		table.insert(argv, a)
	end
	noctalia.runAsync(argv, function(result)
		if result.exitCode ~= 0 then
			local msg = (result.stderr and result.stderr ~= "") and result.stderr
				or ("hourglass failed (exit " .. tostring(result.exitCode) .. ")")
			noctalia.notifyError("Hourglass", msg)
		end
		if cb then
			cb(result)
		end
	end)
end

-- Auto-start `hourglass --background` if the daemon is offline (throttled).
function M.ensureDaemon()
	local now = noctalia.nowMs()
	if now - lastSpawnAttemptMs < 10000 then
		return
	end
	lastSpawnAttemptMs = now
	local bin = M.hourglassBin()
	if noctalia.commandExists(bin) or noctalia.fileExists(bin) then
		noctalia.runAsync({ bin, "--background" })
	end
end

-- Read the daemon status, or nil when the daemon is down / status file stale.
function M.readStatus()
	local path = M.statusPath()
	if not path then
		return nil
	end
	local raw = noctalia.readFile(path)
	if not raw then
		return nil
	end
	local ok, st = pcall(noctalia.json.decode, raw)
	if not ok or type(st) ~= "table" then
		return nil
	end
	if type(st.pid) == "number" and st.pid > 0 then
		local statFile = "/proc/" .. tostring(math.floor(st.pid)) .. "/stat"
		if not noctalia.fileExists(statFile) then
			return nil
		end
	end
	return st
end

-- Remaining seconds from wall clock: while running, derive from
-- willCompleteAtUnix so the display never drifts against the daemon.
function M.remaining(st, nowSec)
	if st.state == "running" and st.willCompleteAtUnix then
		return math.max(0, st.willCompleteAtUnix - nowSec)
	end
	return st.remainingSeconds or 0
end

function M.fmt(rem)
	local m = math.floor(rem / 60)
	local s = rem % 60
	return string.format("%d:%02d", m, s)
end

-- "1h 25m" / "25m" / "45s"
function M.fmtDuration(totalSeconds)
	local s = math.max(0, math.floor(totalSeconds))
	local h = math.floor(s / 3600)
	local m = math.floor((s % 3600) / 60)
	if h > 0 then
		return string.format("%dh %02dm", h, m)
	end
	if m > 0 then
		return string.format("%dm", m)
	end
	return string.format("%ds", s)
end

function M.phaseName(st)
	if st.phase == "hourglass" then
		return "Hourglass"
	elseif st.phase == "shortBreak" then
		return "Short Break"
	elseif st.phase == "longBreak" then
		return "Long Break"
	end
	return st.phase or ""
end

function M.phaseGlyph(st)
	if st.phase == "shortBreak" then
		return "coffee"
	elseif st.phase == "longBreak" then
		return "moon-stars"
	end
	return "hourglass"
end

return M

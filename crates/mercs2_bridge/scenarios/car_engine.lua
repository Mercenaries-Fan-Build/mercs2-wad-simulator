-- A parked EXT (the mid-mission capture's car) 8 m in front of the hero, side on to him, to get in and drive.
-- Send it to a running game, retail through the lua-bridge ASI or mercs2_game:
--   mercs2_repl < car_engine.lua
-- It uses only the game's own bindings, so one file runs in both. Running it again removes the last one's car.
local uHero = Player.GetLocalCharacter()
local x, y, z = Object.GetPosition(uHero)
local nYaw = Object.GetYaw(uHero)
local rYaw = math.rad(nYaw)

if _uScenarioCar and Object.IsAlive(_uScenarioCar) then
  Object.Remove(_uScenarioCar)
end

_uScenarioCar = Pg.Spawn("EXT", x + 8 * math.sin(rYaw), y + 1, z + 8 * math.cos(rYaw), nYaw + 90)

return string.format("hero %s at %.2f %.2f %.2f yaw %.1f, car %s", tostring(uHero), x, y, z, nYaw, tostring(_uScenarioCar))

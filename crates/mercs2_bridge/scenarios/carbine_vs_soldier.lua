-- The hero with a carbine in hand, an armed Venezuelan soldier 12 m in front of him, facing him.
-- Send it to a running game, retail through the lua-bridge ASI or mercs2_game:
--   mercs2_repl < carbine_vs_soldier.lua
-- It uses only the game's own bindings, so one file runs in both. Running it again removes the last one's soldier.
local uHero = Player.GetLocalCharacter()
local x, y, z = Object.GetPosition(uHero)
local nYaw = Object.GetYaw(uHero)
local rYaw = math.rad(nYaw)

if _uScenarioSoldier and Object.IsAlive(_uScenarioSoldier) then
  Object.Remove(_uScenarioSoldier)
end

local uCarbine = Pg.Spawn("Carbine", x, y + 1, z)
Human.Inventory.SetAllWeapons(uHero, {uCarbine})

_uScenarioSoldier = Pg.Spawn("VZ Soldier", x + 12 * math.sin(rYaw), y + 1, z + 12 * math.cos(rYaw), nYaw + 180)

return string.format("hero %s at %.2f %.2f %.2f yaw %.1f, carbine %s, soldier %s", tostring(uHero), x, y, z, nYaw,
  tostring(uCarbine), tostring(_uScenarioSoldier))

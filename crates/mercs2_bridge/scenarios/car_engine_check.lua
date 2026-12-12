-- Puts the hero at the wheel of car_engine.lua's car, a few seconds after it, for a run with nobody at the keys.
--   mercs2_repl < car_engine_check.lua
local uHero = Player.GetLocalCharacter()
local x, y, z = Object.GetPosition(_uScenarioCar)
local bIn = Vehicle.Enter(_uScenarioCar, uHero, "d")
return string.format("car at %.2f %.2f %.2f, the hero gets in: %s", x, y, z, tostring(bIn))

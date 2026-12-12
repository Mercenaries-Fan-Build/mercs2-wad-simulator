-- Where carbine_vs_soldier.lua's two humans stand and what each holds, a few seconds after it.
--   mercs2_repl < carbine_vs_soldier_check.lua
local function Line(sName, uHuman)
  local x, y, z = Object.GetPosition(uHuman)
  local uWeapon = Human.Inventory.GetPrimaryWeapon(uHuman)
  local sWeapon = "no weapon"
  if uWeapon then
    local wx, wy, wz = Object.GetPosition(uWeapon)
    sWeapon = string.format("%s at %.2f %.2f %.2f", tostring(uWeapon), wx, wy, wz)
  end
  return string.format("%s at %.2f %.2f %.2f, %s", sName, x, y, z, sWeapon)
end
return Line("hero", Player.GetLocalCharacter()) .. "\n" .. Line("soldier", _uScenarioSoldier)

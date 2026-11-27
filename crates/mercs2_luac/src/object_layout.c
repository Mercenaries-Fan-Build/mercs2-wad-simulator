/*
** Field offsets of the vendored VM's identity-hashed objects, as the C compiler lays them out.
**
** Patch 04 (`tools/lua51-mercs2/patches/04-deterministic-gc-key-hash.patch`) gives Table, both
** closure kinds, full userdata and lua_State an `unsigned int id` placed right after their leading
** byte fields. On LP64 that is padding the compiler leaves before the next pointer, so no object
** grows. `sys::tests::creation_ids_sit_in_padding` reads these numbers and fails on a target where
** the id does not fit in that hole. Lives outside `vendor/` because `vendor/` is upstream plus the
** declared patches and nothing else.
*/

#include <stddef.h>

#define LUA_CORE

#include "lua.h"
#include "lobject.h"
#include "lstate.h"

struct mercs2luac_ptr_align { char c; void *p; };

/* One row per struct: { sizeof, end of the leading byte fields, offset of id, offset of the
   field after id }, then the alignment of a pointer. Returns the number of values written. */
size_t mercs2luac_object_layout (size_t *out, size_t n) {
  const size_t v[] = {
    sizeof(Table), offsetof(Table, lsizenode) + 1,
      offsetof(Table, id), offsetof(Table, metatable),
    sizeof(CClosure), offsetof(CClosure, nupvalues) + 1,
      offsetof(CClosure, id), offsetof(CClosure, gclist),
    sizeof(LClosure), offsetof(LClosure, nupvalues) + 1,
      offsetof(LClosure, id), offsetof(LClosure, gclist),
    sizeof(Udata), offsetof(Udata, uv.marked) + 1,
      offsetof(Udata, uv.id), offsetof(Udata, uv.metatable),
    sizeof(lua_State), offsetof(lua_State, status) + 1,
      offsetof(lua_State, id), offsetof(lua_State, top),
    offsetof(struct mercs2luac_ptr_align, p)
  };
  size_t i, count = sizeof(v) / sizeof(v[0]);
  for (i = 0; i < count && i < n; i++) out[i] = v[i];
  return count;
}

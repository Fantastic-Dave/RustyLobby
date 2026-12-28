// Added for Rusty Lobby, see src/lobby_sound.cpp.
#pragma once

#include "livekit/adm_proxy.h"

namespace livekit_ffi {
// The factory gives its devices here, and takes them back with nullptr.
void SetSoundDevices(webrtc::scoped_refptr<AdmProxy> adm);
}  // namespace livekit_ffi

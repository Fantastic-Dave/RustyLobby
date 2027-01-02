/*
 * Copyright 2025 LiveKit, Inc.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

#include <algorithm>
#include <iostream>
#include <memory>

#include "api/media_stream_interface.h"
#include "api/video/video_frame.h"
#include "api/video/video_rotation.h"
#include "audio/remix_resample.h"
#include "common_audio/include/audio_util.h"
#include "livekit/media_stream.h"
#include "rtc_base/thread.h"
#include "rtc_base/logging.h"
#include "rtc_base/ref_counted_object.h"
#include "rtc_base/time_utils.h"

// Rusty Lobby: how loud the next track this thread switches on or off should be, or less than 0 to leave it.
// The bindings above this crate keep the track to themselves, but switching it is within reach.
static thread_local double lobby_volume = -1;
extern "C" void lobby_next_volume(double v) { lobby_volume = v; }

namespace livekit_ffi {

MediaStreamTrack::MediaStreamTrack(
    std::shared_ptr<RtcRuntime> rtc_runtime,
    webrtc::scoped_refptr<webrtc::MediaStreamTrackInterface> track)
    : rtc_runtime_(rtc_runtime), track_(std::move(track)) {}

rust::String MediaStreamTrack::kind() const {
  return track_->kind();
}

rust::String MediaStreamTrack::id() const {
  return track_->id();
}

bool MediaStreamTrack::enabled() const {
  return track_->enabled();
}

bool MediaStreamTrack::set_enabled(bool enable) const {
  double volume = lobby_volume;
  lobby_volume = -1;
  bool changed = track_->set_enabled(enable);
  if (volume >= 0 && track_->kind() == webrtc::MediaStreamTrackInterface::kAudioKind) {
    webrtc::scoped_refptr<webrtc::MediaStreamTrackInterface> track = track_;
    rtc_runtime_->signaling_thread()->BlockingCall([track, volume] {
      auto* source = static_cast<webrtc::AudioTrackInterface*>(track.get())->GetSource();
      if (source) source->SetVolume(volume);
    });
  }
  return changed;
}

TrackState MediaStreamTrack::state() const {
  return static_cast<TrackState>(track_->state());
}

}  // namespace livekit_ffi

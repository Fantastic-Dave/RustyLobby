// Added for Rusty Lobby: the microphone and speakers without a call of WebRTC's own, for networks
// whose voice a plugin carries. The sound still goes through the same echo cancelling, gain control
// and noise filters as in every other call.

#include <atomic>
#include <memory>
#include <mutex>
#include <vector>

#include "api/audio/audio_device_defines.h"
#include "api/audio/audio_processing.h"
#include "api/audio/builtin_audio_processing_builder.h"
#include "api/environment/environment_factory.h"
#include "common_audio/resampler/include/push_resampler.h"
#include "livekit/adm_proxy.h"
#include "livekit/lobby_sound.h"
#include "rtc_base/logging.h"

namespace livekit_ffi {

std::unique_ptr<webrtc::CustomProcessing> MakeCaptureFilter();

namespace {

constexpr int kRate = 48000;
constexpr size_t kFrame = kRate / 100;

// 10 ms of mono at 48 kHz, both ways.
typedef void (*MicFn)(const int16_t* samples, size_t count);
typedef void (*PlayFn)(int16_t* samples, size_t count);

class Sound : public webrtc::AudioTransport {
 public:
  Sound(MicFn mic, PlayFn play) : mic_(mic), play_(play) {
    webrtc::BuiltinAudioProcessingBuilder b;
    b.SetCapturePostProcessing(MakeCaptureFilter());
    apm_ = b.Build(webrtc::CreateEnvironment());
  }

  void Options(bool echo, bool gain, bool noise) {
    webrtc::AudioProcessing::Config c;
    c.pipeline.maximum_internal_processing_rate = kRate;
    c.high_pass_filter.enabled = true;
    c.echo_canceller.enabled = echo;
#if defined(__ANDROID__)
    c.echo_canceller.mobile_mode = true;
#endif
    c.gain_controller2.enabled = gain;
    c.gain_controller2.adaptive_digital.enabled = gain;
    c.noise_suppression.enabled = noise;
    c.noise_suppression.level =
        webrtc::AudioProcessing::Config::NoiseSuppression::kHigh;
    apm_->ApplyConfig(c);
  }

  int32_t RecordedDataIsAvailable(const void* samples, size_t count, size_t,
                                  size_t channels, uint32_t rate,
                                  uint32_t delay, int32_t, uint32_t level,
                                  bool key, uint32_t& new_level) override {
    // 0 leaves the system's microphone volume alone.
    new_level = 0;
    if (count == 0 || channels == 0 || count != rate / 100) return 0;
    int16_t out[kFrame];
    apm_->set_stream_delay_ms(static_cast<int>(delay));
    apm_->set_stream_key_pressed(key);
    if (apm_->ProcessStream(static_cast<const int16_t*>(samples),
                            webrtc::StreamConfig(rate, channels),
                            webrtc::StreamConfig(kRate, 1), out) == 0) {
      mic_(out, kFrame);
    }
    return 0;
  }

  int32_t NeedMorePlayData(size_t count, size_t, size_t channels,
                           uint32_t rate, void* samples, size_t& out_count,
                           int64_t* elapsed, int64_t* ntp) override {
    *elapsed = -1;
    *ntp = -1;
    out_count = count;
    int16_t* out = static_cast<int16_t*>(samples);
    int16_t in[kFrame] = {0};
    play_(in, kFrame);
    webrtc::StreamConfig mono(kRate, 1);
    int16_t scratch[kFrame];
    apm_->ProcessReverseStream(in, mono, mono, scratch);
    if (count == kFrame) {
      Spread(in, count, channels, out);
    } else {
      line_.resize(count);
      resampler_.Resample(webrtc::MonoView<const int16_t>(in, kFrame),
                          webrtc::MonoView<int16_t>(line_.data(), count));
      Spread(line_.data(), count, channels, out);
    }
    return 0;
  }

  void PullRenderData(int, int, size_t, size_t, void*, int64_t*,
                      int64_t*) override {}

 private:
  static void Spread(const int16_t* in, size_t count, size_t channels,
                     int16_t* out) {
    for (size_t i = 0; i < count; i++)
      for (size_t c = 0; c < channels; c++) *out++ = in[i];
  }

  const MicFn mic_;
  const PlayFn play_;
  webrtc::scoped_refptr<webrtc::AudioProcessing> apm_;
  webrtc::PushResampler<int16_t> resampler_;
  std::vector<int16_t> line_;
};

std::mutex g_lock;
webrtc::scoped_refptr<AdmProxy> g_adm;
std::unique_ptr<Sound> g_sound;

void Stop() {
  if (!g_sound) return;
  if (g_adm) {
    g_adm->StopRecording();
    g_adm->StopPlayout();
    g_adm->Divert(nullptr);
  }
  g_sound = nullptr;
}

}  // namespace

void SetSoundDevices(webrtc::scoped_refptr<AdmProxy> adm) {
  std::lock_guard<std::mutex> l(g_lock);
  Stop();
  g_adm = std::move(adm);
}

// Bit 1: people can be heard. Bit 2: the microphone works.
extern "C" int lobby_sound_start(bool echo, bool gain, bool noise, MicFn mic,
                                 PlayFn play) {
  std::lock_guard<std::mutex> l(g_lock);
  Stop();
  if (!g_adm) return 0;
  auto sound = std::make_unique<Sound>(mic, play);
  sound->Options(echo, gain, noise);
  if (!g_adm->Divert(sound.get())) return 0;
  g_sound = std::move(sound);
  int ok = 0;
  if (g_adm->InitPlayout() == 0 && g_adm->StartPlayout() == 0) ok |= 1;
  if (g_adm->InitRecording() == 0 && g_adm->StartRecording() == 0 &&
      g_adm->Recording()) {
    ok |= 2;
  }
  return ok;
}

extern "C" void lobby_sound_options(bool echo, bool gain, bool noise) {
  std::lock_guard<std::mutex> l(g_lock);
  if (g_sound) g_sound->Options(echo, gain, noise);
}

extern "C" void lobby_sound_stop() {
  std::lock_guard<std::mutex> l(g_lock);
  Stop();
}

}  // namespace livekit_ffi

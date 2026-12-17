import argparse
import math
import pathlib
import random
import struct
import wave

SAMPLE_RATE = 48000
PEAK_HEADROOM = 0.65
MAX_INT16 = 32767

PROFILES = {
    "cherry-blue": {
        "duration": 0.080,
        "click_delay": 0.004,
        "click_freq": 3100.0,
        "click_decay": 0.0022,
        "click_gain": 0.95,
        "body_delay": 0.011,
        "body_freq": 460.0,
        "body_decay": 0.013,
        "body_gain": 0.60,
        "noise_decay": 0.0035,
        "noise_gain": 0.42,
    },
    "cherry-brown": {
        "duration": 0.075,
        "click_delay": 0.002,
        "click_freq": 1350.0,
        "click_decay": 0.0030,
        "click_gain": 0.42,
        "body_delay": 0.009,
        "body_freq": 360.0,
        "body_decay": 0.016,
        "body_gain": 0.85,
        "noise_decay": 0.0045,
        "noise_gain": 0.32,
    },
    "cherry-red": {
        "duration": 0.068,
        "click_delay": 0.0,
        "click_freq": 880.0,
        "click_decay": 0.0026,
        "click_gain": 0.25,
        "body_delay": 0.004,
        "body_freq": 280.0,
        "body_decay": 0.017,
        "body_gain": 0.92,
        "noise_decay": 0.0040,
        "noise_gain": 0.26,
    },
}


def synthesize_press(profile_name, variation):
    cfg = PROFILES[profile_name]
    rng = random.Random(f"{profile_name}:{variation}")
    pitch_scale = 0.94 + 0.04 * (variation - 1)
    frame_count = int(round(SAMPLE_RATE * cfg["duration"]))
    fade_frames = int(round(SAMPLE_RATE * 0.012))
    fade_start = max(0, frame_count - fade_frames)
    raw = []

    for index in range(frame_count):
        t = index / SAMPLE_RATE
        sample = 0.0

        tc = t - cfg["click_delay"]
        if tc >= 0.0:
            click_env = (1.0 - math.exp(-tc / 0.00025)) * math.exp(-tc / cfg["click_decay"])
            f_click = cfg["click_freq"] * pitch_scale
            click_wave = (
                0.65 * math.sin(2.0 * math.pi * f_click * tc)
                + 0.35 * math.sin(2.0 * math.pi * (f_click * 1.48) * tc)
            )
            sample += cfg["click_gain"] * click_env * click_wave

        tb = t - cfg["body_delay"]
        if tb >= 0.0:
            body_env = (1.0 - math.exp(-tb / 0.0006)) * math.exp(-tb / cfg["body_decay"])
            f_body = cfg["body_freq"] * pitch_scale
            body_wave = (
                0.75 * math.sin(2.0 * math.pi * f_body * tb)
                + 0.30 * math.sin(2.0 * math.pi * (f_body * 1.85) * tb)
                + 0.15 * math.sin(2.0 * math.pi * (f_body * 2.90) * tb)
            )
            sample += cfg["body_gain"] * body_env * body_wave

        noise_env = math.exp(-t / cfg["noise_decay"])
        sample += cfg["noise_gain"] * noise_env * (rng.uniform(-1.0, 1.0))

        if index >= fade_start:
            fade_pos = (index - fade_start) / max(1, fade_frames - 1)
            sample *= 0.5 * (1.0 + math.cos(math.pi * fade_pos))

        raw.append(sample)

    peak = max((abs(value) for value in raw), default=1.0)
    scale = (PEAK_HEADROOM * MAX_INT16) / peak if peak > 0.0 else 0.0
    return [max(-MAX_INT16, min(MAX_INT16, int(round(value * scale)))) for value in raw]


def write_wav(output_path, pcm):
    output_path.parent.mkdir(parents=True, exist_ok=True)
    frames = b"".join(struct.pack("<h", sample) for sample in pcm)
    with wave.open(str(output_path), "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(SAMPLE_RATE)
        wav_file.writeframes(frames)


def main():
    default_root = pathlib.Path(__file__).resolve().parent.parent / "public" / "sounds" / "keyboard"
    parser = argparse.ArgumentParser()
    parser.add_argument("--output-dir", type=pathlib.Path, default=default_root)
    args = parser.parse_args()
    for profile_name in PROFILES:
        for variation in range(1, 5):
            pcm = synthesize_press(profile_name, variation)
            write_wav(args.output_dir / profile_name / f"press-{variation}.wav", pcm)


if __name__ == "__main__":
    main()

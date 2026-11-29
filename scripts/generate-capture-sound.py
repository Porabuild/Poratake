import argparse
import math
import pathlib
import struct
import wave

SAMPLE_RATE = 44100
DURATION_SECONDS = 0.24
PEAK_HEADROOM = 0.55
MAX_INT16 = 32767


def synthesize_shutter_samples():
    frame_count = int(round(SAMPLE_RATE * DURATION_SECONDS))
    fade_frames = int(round(SAMPLE_RATE * 0.02))
    fade_start = frame_count - fade_frames
    raw = []

    for index in range(frame_count):
        t = index / SAMPLE_RATE
        attack = 1.0 - math.exp(-t / 0.0008)

        click_phase = 2.0 * math.pi * (
            1200.0 * t + 2200.0 * 0.0028 * (1.0 - math.exp(-t / 0.0028))
        )
        click_env = (1.0 - math.exp(-t / 0.0003)) * math.exp(-t / 0.0042)
        click = 0.65 * click_env * math.sin(click_phase)

        if t >= 0.014:
            dt = t - 0.014
            second_phase = 2.0 * math.pi * (
                1560.0 * dt + 1400.0 * 0.002 * (1.0 - math.exp(-dt / 0.002))
            )
            second_env = (1.0 - math.exp(-dt / 0.0003)) * math.exp(-dt / 0.0032)
            click += 0.22 * second_env * math.sin(second_phase)

        glass = (
            0.22 * math.exp(-t / 0.042) * math.sin(2.0 * math.pi * 659.25 * t)
            + 1.0 * math.exp(-t / 0.048) * math.sin(2.0 * math.pi * 1318.51 * t)
            + 0.26 * math.exp(-t / 0.036) * math.sin(2.0 * math.pi * 1975.53 * t)
            + 0.38 * math.exp(-t / 0.030) * math.sin(2.0 * math.pi * 2637.02 * t)
            + 0.10 * math.exp(-t / 0.018) * math.sin(2.0 * math.pi * 3951.07 * t)
        )

        sample = click + attack * glass
        if index >= fade_start:
            fade_pos = (index - fade_start) / max(1, fade_frames - 1)
            sample *= 0.5 * (1.0 + math.cos(math.pi * fade_pos))

        raw.append(sample)

    peak = max((abs(value) for value in raw), default=1.0)
    scale = (PEAK_HEADROOM * MAX_INT16) / peak if peak > 0.0 else 0.0
    pcm = [max(-MAX_INT16, min(MAX_INT16, int(round(value * scale)))) for value in raw]
    return pcm


def write_wav(output_path):
    output_path.parent.mkdir(parents=True, exist_ok=True)
    pcm = synthesize_shutter_samples()
    frames = b"".join(struct.pack("<h", sample) for sample in pcm)
    with wave.open(str(output_path), "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(SAMPLE_RATE)
        wav_file.writeframes(frames)


def main():
    default_output = pathlib.Path(__file__).resolve().parent.parent / "public" / "sounds" / "capture.wav"
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=pathlib.Path, default=default_output)
    args = parser.parse_args()
    write_wav(args.output)


if __name__ == "__main__":
    main()

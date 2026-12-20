import { execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import { MEDIA, media } from "./media";

/**
 * Makes the test media with ffmpeg's own encoders (no x264 needed): a photo,
 * a grainy PNG and a two-second clip with sound.
 */
export default function setup() {
  mkdirSync(MEDIA, { recursive: true });
  const ffmpeg = (...args: string[]) =>
    execFileSync(process.env.FFMPEG ?? "ffmpeg", ["-hide_banner", "-loglevel", "error", "-y", ...args]);
  ffmpeg("-f", "lavfi", "-i", "testsrc2=size=960x640", "-frames:v", "1", "-q:v", "2", media("photo.jpg"));
  // Grain, like a photo: a flat test pattern is already tiny as PNG and would be kept.
  ffmpeg("-f", "lavfi", "-i", "testsrc2=size=640x426", "-vf", "noise=alls=12:allf=t", "-frames:v", "1", media("scan.png"));
  ffmpeg(
    "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30",
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
    "-t", "2", "-c:v", "mpeg4", "-q:v", "2", "-c:a", "aac", "-b:a", "128k",
    "-movflags", "+faststart", media("clip.mp4"),
  );
}

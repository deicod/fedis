import type { Connection } from "../api/connection.svelte.ts";
import { file } from "../api/reading.ts";

const ENDINGS: Record<string, string> = {
  "image/jpeg": "jpg",
  "image/png": "png",
  "image/gif": "gif",
  "audio/wav": "wav",
  "video/x-yuv4mpeg": "y4m",
};

/**
 * Hand a file to the person as a download. The browser reads the copy a moment
 * after the click. It goes after a minute or together with the page.
 */
export async function save(
  api: Connection,
  url: string,
  name: string,
  signal: AbortSignal,
): Promise<void> {
  const blob = await file(api, url, { signal });
  if (signal.aborted) return;
  const link = document.createElement("a");
  link.href = URL.createObjectURL(blob);
  link.download = `${name}.${ENDINGS[blob.type] ?? "bin"}`;
  link.click();
  const release = () => URL.revokeObjectURL(link.href);
  setTimeout(release, 60_000);
  signal.addEventListener("abort", release);
}

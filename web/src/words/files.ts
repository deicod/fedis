import type { FileLimits } from "../api/entities.ts";
import { Failure } from "../api/failure.ts";
import { preferences } from "../shell/preferences.svelte.ts";
import type { Attached, Reason, Rule } from "../write/files.svelte.ts";
import { catalog } from "./catalog.ts";
import { explain } from "./failures.ts";

type Limits = Partial<FileLimits> & { most?: number | undefined };

/** The side of a square with this area, because nobody imagines an area */
const side = (area = 0) => Math.floor(Math.sqrt(area));
const megabytes = (bytes = 0) => Math.floor(bytes / 2 ** 20);

export const files = catalog({
  en: {
    /** Names the controls of one file */
    file: (at: number, count: number, name: string) =>
      `File ${at} of ${count}: ${name}`,
    /** Names a file of a published post */
    kinds: {
      image: "Image",
      gifv: "Animation",
      audio: "Sound",
      video: "Video",
      unknown: "File",
    },
    describe: "Description",
    seen: "What does it show? For people who can't see it.",
    heard: "What is there to hear? For people who can't hear it.",
    earlier: "Move up",
    later: "Move down",
    moved: (at: number, count: number) => `Now file ${at} of ${count}`,
    remove: "Remove file",
    retry: "Try again",
    preparing: "Preparing…",
    sending: (part: string) => `Uploading, ${part}`,
    processing: "Fedis is processing it…",
    ready: (count: number) =>
      count === 1 ? "The file is ready." : `All ${count} files are ready.`,
    refusals: {
      video: () => "Fedis can't play videos yet.",
      sound: (limits: Limits) =>
        `Sound has to be a WAV file with 16 bits, up to ${limits.audio_duration_limit} seconds and ${megabytes(limits.audio_size_limit)} MB.`,
      animation: (limits: Limits) =>
        `An animated GIF can have ${limits.video_frame_limit} full frames, ${limits.video_frame_rate_limit} per second, ${limits.video_duration_limit} seconds and an area of ${side(limits.video_matrix_limit)} × ${side(limits.video_matrix_limit)} pixels at most.`,
      unreadable: () => "This browser can't open it as an image.",
      blocked: () =>
        "Your browser keeps pages from reading images. Allow it here and add the file again.",
      many: ({ most }: Limits) => `A post can have up to ${most} files.`,
      alone: () => "Sound needs a post of its own.",
      storage: () => "This server doesn't store files.",
      poll: () => "A post can have files or a poll. Remove the poll first.",
      rejected: () => "Fedis can't process this file.",
      gone: () => "This file is no longer on the server. Add it again.",
      interrupted: () =>
        "The page was left before this file had arrived. Add it again.",
    },
  },
  de: {
    file: (at: number, count: number, name: string) =>
      `Datei ${at} von ${count}: ${name}`,
    kinds: {
      image: "Bild",
      gifv: "Animation",
      audio: "Ton",
      video: "Video",
      unknown: "Datei",
    },
    describe: "Beschreibung",
    seen: "Was ist zu sehen? Für alle, die es nicht sehen können.",
    heard: "Was ist zu hören? Für alle, die es nicht hören können.",
    earlier: "Nach oben",
    later: "Nach unten",
    moved: (at: number, count: number) => `Jetzt Datei ${at} von ${count}`,
    remove: "Datei entfernen",
    retry: "Noch einmal versuchen",
    preparing: "Wird vorbereitet …",
    sending: (part: string) => `Wird hochgeladen, ${part}`,
    processing: "Fedis verarbeitet sie …",
    ready: (count: number) =>
      count === 1
        ? "Die Datei ist bereit."
        : `Alle ${count} Dateien sind bereit.`,
    refusals: {
      video: () => "Fedis kann noch keine Videos abspielen.",
      sound: (limits: Limits) =>
        `Ton muss eine WAV-Datei mit 16 Bit sein, höchstens ${limits.audio_duration_limit} Sekunden und ${megabytes(limits.audio_size_limit)} MB.`,
      animation: (limits: Limits) =>
        `Ein animiertes GIF kann höchstens ${limits.video_frame_limit} volle Einzelbilder, ${limits.video_frame_rate_limit} pro Sekunde, ${limits.video_duration_limit} Sekunden und die Fläche von ${side(limits.video_matrix_limit)} × ${side(limits.video_matrix_limit)} Pixeln haben.`,
      unreadable: () => "Dieser Browser kann das nicht als Bild öffnen.",
      blocked: () =>
        "Dein Browser lässt Seiten keine Bilder lesen. Erlaub es hier und füg die Datei noch einmal hinzu.",
      many: ({ most }: Limits) =>
        `Ein Beitrag kann höchstens ${most} Dateien haben.`,
      alone: () => "Ton braucht einen eigenen Beitrag.",
      storage: () => "Dieser Server speichert keine Dateien.",
      poll: () =>
        "Ein Beitrag kann Dateien oder eine Umfrage haben. Entfern zuerst die Umfrage.",
      rejected: () => "Fedis kann diese Datei nicht verarbeiten.",
      gone: () =>
        "Diese Datei ist nicht mehr auf dem Server. Füg sie noch einmal hinzu.",
      interrupted: () =>
        "Die Seite wurde verlassen, bevor diese Datei angekommen war. Füg sie noch einmal hinzu.",
    },
  },
});

/** Why files were not added */
export const refusal = (reason: Rule, limits: Limits) =>
  files().refusals[reason](limits);

/** Why a file that was added cannot go with the post */
export function trouble(
  { kind }: Attached,
  reason: Reason,
  limits: FileLimits | undefined,
  profile: string,
): string {
  if (reason instanceof Failure) {
    return explain(reason, preferences.language, { profile, about: "file" });
  }
  const { refusals } = files();
  // The client cannot check everything that Fedis expects of a sound.
  const sound = reason === "rejected" && kind === "audio" && limits;
  return refusals[sound ? "sound" : reason](limits ?? {});
}

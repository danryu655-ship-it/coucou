// Images and video in the chat — the island's side of media.rs.
//
// A media turn is not a chat turn: the user types `/gambar <prompt>` or
// `/video <prompt>`, Rust calls the provider, and the answer is a media
// block (```coucou-media) carrying the finished file, rendered as a card
// with the picture (or, for a video, its status and an Open button) — the
// same shape as the mail plan's ```coucou-mail block.

export type MediaKind = "image" | "video";

export interface MediaProviderDef {
  id: string;
  name: string;
  /** The honest free/trial note, as the provider states it. */
  note: string;
  /** Credential store entry of its API key; null needs no key at all. */
  key: string | null;
  image: boolean;
  video: boolean;
}

export const MEDIA_PROVIDERS: readonly MediaProviderDef[] = [
  { id: "pollinations-classic", name: "Pollinations (free)", note: "Free, no key — 1 image per 45 s", key: null, image: true, video: false },
  { id: "pollinations", name: "Pollinations", note: "Trial — Quest credit about $3, then paid", key: "pollinations-api-key", image: true, video: true },
  { id: "together", name: "Together AI", note: "Trial — $5 signup credit", key: "together-api-key", image: true, video: false },
  { id: "stability", name: "Stability AI", note: "Trial — 25 credits, one-off", key: "stability-api-key", image: true, video: false },
  { id: "replicate", name: "Replicate", note: "Trial — Try for Free, limited runs", key: "replicate-api-key", image: true, video: true },
  { id: "fal", name: "fal.ai", note: "Trial — starter credit, amount unverified", key: "fal-api-key", image: true, video: true },
  { id: "leonardo", name: "Leonardo.Ai", note: "Trial — $5 API credit after card verification; web tokens do not fund the API", key: "leonardo-api-key", image: true, video: false },
  { id: "wavespeed", name: "WaveSpeedAI", note: "Trial — $1 credit, one-off", key: "wavespeed-api-key", image: true, video: false },
];

export function mediaProvider(id: string): MediaProviderDef | undefined {
  return MEDIA_PROVIDERS.find((p) => p.id === id);
}

/** `/gambar <prompt>` or `/video <prompt>` — also in English, `/image` and `/video`. */
export function parseMediaCommand(query: string): { kind: MediaKind; prompt: string } | null {
  const m = /^\/(gambar|image|video)\s+([\s\S]+)$/.exec(query.trim());
  if (!m) return null;
  const kind: MediaKind = m[1] === "video" ? "video" : "image";
  const prompt = m[2].trim();
  return prompt ? { kind, prompt } : null;
}

export interface MediaResult {
  kind: MediaKind;
  provider: string;
  prompt: string;
  file: string;
  dataUrl?: string;
  remoteUrl?: string;
}

export interface MediaJob {
  jobId: string;
  provider: string;
  kind: MediaKind;
  prompt: string;
  /** "working" | "done" | "failed". */
  status: string;
  file?: string;
  error?: string;
}

const FENCE = "```coucou-media";

/** The media block of an assistant message, if it has one. */
export function splitMedia(content: string): { prose: string; media: MediaResult | MediaJob | null } {
  const start = content.indexOf(FENCE);
  if (start < 0) return { prose: content, media: null };
  const end = content.indexOf("```", start + FENCE.length);
  if (end < 0) return { prose: content, media: null };
  try {
    const media = JSON.parse(content.slice(start + FENCE.length, end).trim()) as MediaResult | MediaJob;
    if (typeof media !== "object" || media === null) return { prose: content, media: null };
    const prose = (content.slice(0, start) + content.slice(end + 3)).trim();
    return { prose, media };
  } catch {
    return { prose: content, media: null };
  }
}

/** An assistant message carrying a media result or job, as one block. */
export function mediaBlock(media: MediaResult | MediaJob, prose = ""): string {
  return `${prose}\n${FENCE}\n${JSON.stringify(media)}\n\`\`\``;
}

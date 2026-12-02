// The media helpers (src/core/media.ts): `/gambar` and `/video` parsing, the
// provider table (one free image provider, the rest trials with their own key),
// and the media block that carries a picture or a video job inside a chat entry.

import { test } from "node:test";
import assert from "node:assert/strict";
import { installFakeDom } from "./fakedom.mjs";

installFakeDom();
const { MEDIA_PROVIDERS, mediaProvider, parseMediaCommand, mediaBlock, splitMedia } =
  await import("../src/core/media.ts");

test("the free Pollinations image needs no key and is the default", () => {
  const free = mediaProvider("pollinations-classic");
  assert.equal(free.name, "Pollinations (free)");
  assert.equal(free.key, null);
  assert.equal(free.image, true);
  assert.equal(free.video, false);
  assert.equal(mediaProvider("unknown-id"), undefined);
});

test("every keyed provider names its own key and says what it costs", () => {
  const keyed = MEDIA_PROVIDERS.filter((p) => p.key);
  assert.ok(keyed.length >= 6);
  for (const p of keyed) {
    assert.match(p.note, /trial|credit|Trial/i, `${p.id} hides its cost`);
    assert.match(p.key, /-api-key$/, `${p.id} key name`);
  }
  // No two providers share one key slot.
  assert.equal(new Set(keyed.map((p) => p.key)).size, keyed.length);
});

test("a video provider exists for each video-capable entry", () => {
  const video = MEDIA_PROVIDERS.filter((p) => p.video);
  assert.ok(video.length >= 2);
  assert.ok(video.some((p) => p.id === "pollinations"));
});

test("parseMediaCommand catches /gambar, /video and /image", () => {
  assert.deepEqual(parseMediaCommand("/gambar a cat in the rain"), { kind: "image", prompt: "a cat in the rain" });
  assert.deepEqual(parseMediaCommand("/video a dog running"), { kind: "video", prompt: "a dog running" });
  assert.deepEqual(parseMediaCommand("/image a sunset"), { kind: "image", prompt: "a sunset" });
  assert.equal(parseMediaCommand("/gambar"), null);
  assert.equal(parseMediaCommand("/gambar   "), null);
  assert.equal(parseMediaCommand("/video"), null);
  assert.equal(parseMediaCommand("hello world"), null);
  assert.equal(parseMediaCommand("/gambarx a cat"), null);
});

test("a media block round-trips through a chat entry", () => {
  const media = { kind: "image", provider: "pollinations-classic", prompt: "a cat", filePath: "/tmp/cat.png", dataUrl: "data:image/png;base64,AAA" };
  const text = `here is your picture\n${mediaBlock(media)}`;
  const { prose, media: back } = splitMedia(text);
  assert.equal(prose, "here is your picture");
  assert.deepEqual(back, media);
  assert.deepEqual(splitMedia("plain text"), { prose: "plain text", media: null });
});

test("a video job block carries its status", () => {
  const media = { kind: "video", provider: "pollinations", prompt: "a dog", jobId: "abc", status: "working" };
  const { media: back } = splitMedia(mediaBlock(media));
  assert.equal(back.jobId, "abc");
  assert.equal(back.status, "working");
});

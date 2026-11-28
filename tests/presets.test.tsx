import { test } from "node:test";
import assert from "node:assert/strict";
import { build } from "esbuild";
import { mkdtemp, rm } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

test("liquid glass is an additive creative preset and other presets stay flat", async () => {
  const temporary = await mkdtemp(fileURLToPath(new URL("./.preset-test-", import.meta.url)));
  const output = `${temporary}/presets.mjs`;
  try {
    await build({
      stdin: {
        contents: 'export { defaultSettings } from "./App"; export * from "./presets";',
        resolveDir: fileURLToPath(new URL("../src", import.meta.url)),
        sourcefile: "preset-test-entry.ts",
      },
      outfile: output,
      bundle: true,
      format: "esm",
      platform: "node",
      jsx: "automatic",
      external: ["react", "react/jsx-runtime"],
      loader: { ".css": "empty" },
      define: { __APP_VERSION__: '"1.3.2"' },
      plugins: [{
        name: "native-test-boundary",
        setup(builder) {
          builder.onResolve({ filter: /^@tauri-apps\// }, (args) => ({ path: args.path, namespace: "native" }));
          builder.onLoad({ filter: /.*/, namespace: "native" }, () => ({
            contents: `
              export const listen = async () => () => {};
              export const invoke = async () => undefined;
              export const check = async () => null;
              export const relaunch = async () => {};
              export const openUrl = async () => {};
              export const enable = async () => {};
              export const disable = async () => {};
              export const isEnabled = async () => false;
            `,
          }));
        },
      }],
    });
    const module = await import(pathToFileURL(output).href);
    const { presets, applyPreset, defaultSettings } = module;
    const liquid = presets.find((preset: { id: string }) => preset.id === "liquid-glass");
    assert.ok(liquid, "liquid glass preset exists");
    assert.equal(liquid.category, "creative");
    assert.equal(liquid.settings.lyricsEffect, "liquid-glass");
    const clear = presets.find((preset: { id: string }) => preset.id === "liquid-glass-clear");
    assert.ok(clear, "clear liquid glass preset exists");
    assert.equal(clear.category, "creative");
    assert.equal(clear.settings.lyricsEffect, "liquid-glass-clear");
    assert.equal(defaultSettings.lyricsEffect, "none", "effect is opt-in");

    const preferences = {
      ...defaultSettings,
      language: "en" as const,
      karaokeEnabled: false,
      isLocked: false,
      lyricsPrevLines: 2,
      lyricsNextLines: 1,
      customCSS: ".keep { color: red; }",
    };
    const glass = applyPreset(preferences, liquid);
    assert.equal(glass.lyricsEffect, "liquid-glass");
    assert.equal(glass.language, "en", "language is preserved");
    assert.equal(glass.karaokeEnabled, false, "karaoke preference is preserved");
    assert.equal(glass.isLocked, false, "lock state is preserved");
    assert.equal(glass.lyricsPrevLines, 2, "previous-line count is preserved");
    assert.equal(glass.customCSS, preferences.customCSS, "custom CSS is preserved");

    const clearApplied = applyPreset(preferences, clear);
    assert.equal(clearApplied.lyricsEffect, "liquid-glass-clear");
    assert.equal(clearApplied.language, "en", "clear presets also preserve preferences");

    const clean = presets.find((preset: { id: string }) => preset.id === "clean-text");
    const flat = applyPreset(glass, clean);
    assert.equal(flat.lyricsEffect, "none", "switching presets disables liquid glass");
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});

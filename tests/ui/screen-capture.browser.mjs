import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";

const { chromium } = await import(pathToFileURL("/home/rove/luraph-agents/tiktok/node_modules/playwright-core/index.mjs").href);
const server = createServer((request, response) => {
  if (request.url === "/screen-capture.js") {
    response.writeHead(200, { "content-type": "text/javascript" });
    response.end(readFileSync(new URL("../../ui/screen-capture.js", import.meta.url)));
    return;
  }
  response.writeHead(200, { "content-type": "text/html" });
  response.end("<!doctype html><body></body>");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const browser = await chromium.launch({ executablePath: process.env.CHROME ?? "/home/rove/.cache/ms-playwright/chromium-1148/chrome-linux/chrome", args: ["--no-sandbox"] });
try {
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}`, { waitUntil: "load" });
  const pixels = await page.evaluate(async () => {
    const { compositeScreenCapture } = await import("./screen-capture.js");
    const world = document.createElement("canvas");
    world.width = world.height = 64;
    world.style.cssText = "width:32px;height:32px";
    document.body.append(world);
    const worldContext = world.getContext("2d");
    worldContext.fillStyle = "#ff0000";
    worldContext.fillRect(0, 0, 64, 64);
    const gui = document.createElement("div");
    gui.style.cssText = "position:absolute;left:0;top:0;width:32px;height:32px;color:white;transform:scale(.5)";
    const child = document.createElement("div");
    child.style.cssText = "width:20px;height:20px;background:#00ff00";
    gui.append(child);
    document.body.append(gui);
    const data = await compositeScreenCapture({ worldCanvas: world, guiRoot: gui });
    const image = new Image();
    await new Promise((resolve, reject) => { image.onload = resolve; image.onerror = reject; image.src = data; });
    const output = document.createElement("canvas");
    output.width = output.height = 64;
    const context = output.getContext("2d");
    context.drawImage(image, 0, 0);
    return {
      inside: [...context.getImageData(5, 5, 1, 1).data],
      scaled: [...context.getImageData(30, 30, 1, 1).data],
      outside: [...context.getImageData(50, 50, 1, 1).data],
    };
  });
  assert.deepEqual(pixels.inside, [0, 255, 0, 255]);
  assert.deepEqual(pixels.scaled, [0, 255, 0, 255]);
  assert.deepEqual(pixels.outside, [255, 0, 0, 255]);
  console.log("Browser screen capture: world and GUI pixels passed.");
} finally {
  await browser.close();
  server.close();
}

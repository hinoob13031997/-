import { cp, mkdir, readFile, writeFile, access } from "node:fs/promises";
import { resolve } from "node:path";

const root = process.cwd();
for (const item of ["src/index.html", "src/config.json", "src/rules-template.xlsx.b64", "src-tauri/tauri.conf.json", "src-tauri/src/lib.rs"]) {
  try { await access(resolve(root, item)); }
  catch { throw new Error("Не найден обязательный файл приложения: " + item); }
}
const templateB64 = await readFile(resolve(root, "src/rules-template.xlsx.b64"), "utf8");
await writeFile(resolve(root, "src/rules-template.xlsx"), Buffer.from(templateB64.trim(), "base64"));
await mkdir(resolve(root, "src/vendor"), { recursive: true });
await cp(resolve(root, "node_modules/xlsx/dist/xlsx.full.min.js"), resolve(root, "src/vendor/xlsx.full.min.js"));
console.log("Локальные ресурсы подготовлены. Внешние CDN не используются.");

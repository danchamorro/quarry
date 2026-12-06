#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const siteRoot = path.join(repoRoot, "site");
const claimsPath = path.join(__dirname, "site-claims.json");
const claims = JSON.parse(fs.readFileSync(claimsPath, "utf8"));

const htmlText = fs.readFileSync(path.join(siteRoot, "index.html"), "utf8");
const raceText = fs.readFileSync(path.join(siteRoot, "js", "race.js"), "utf8");
const siteCombined = `${htmlText}\n${raceText}`;

let sourceChecked = 0;
let siteChecked = 0;
let videoChecked = 0;
let failures = 0;

for (const [key, entry] of Object.entries(claims.benchmarks)) {
  const srcPath = path.join(repoRoot, entry.source.split("#")[0]);
  if (!fs.existsSync(srcPath)) {
    console.error(`FAIL [${key}]: missing source file ${entry.source}`);
    failures += 1;
    continue;
  }
  const text = fs.readFileSync(srcPath, "utf8");
  const needle = String(entry.sourcePattern ?? entry.value);
  if (!text.includes(needle)) {
    console.error(`FAIL [${key}]: source pattern "${needle}" not found in ${entry.source}`);
    failures += 1;
  } else {
    sourceChecked += 1;
  }

  const checks = Array.isArray(entry.contextChecks) ? entry.contextChecks : [];
  for (const check of checks) {
    const targetPath = path.join(repoRoot, check.file);
    if (!fs.existsSync(targetPath)) {
      console.error(`FAIL [${key}]: missing target file ${check.file}`);
      failures += 1;
      continue;
    }
    const targetText = fs.readFileSync(targetPath, "utf8");
    if (!targetText.includes(check.pattern)) {
      console.error(`FAIL [${key}]: contextual claim "${check.pattern}" not found in ${check.file}`);
      failures += 1;
    } else {
      siteChecked += 1;
    }
  }
}

// Also verify every VERIFIED_CLAIMS entry in video-studio/src/claims.ts against its declared source doc
const videoClaimsPath = path.join(repoRoot, "video-studio", "src", "claims.ts");
if (fs.existsSync(videoClaimsPath)) {
  const videoClaimsSrc = fs.readFileSync(videoClaimsPath, "utf8");
  const entryRe = /(\w+):\s*\{\s*value:\s*"([^"]+)",[\s\S]*?source:\s*"([^"]+)"\s*,?\s*\}/g;
  let match;
  while ((match = entryRe.exec(videoClaimsSrc)) !== null) {
    const [, key, value, source] = match;
    const srcPath = path.join(repoRoot, source.split("#")[0]);
    if (!fs.existsSync(srcPath)) {
      console.error(`FAIL [video:${key}]: missing source file ${source}`);
      failures += 1;
      continue;
    }
    const text = fs.readFileSync(srcPath, "utf8");
    if (!text.includes(value)) {
      console.error(`FAIL [video:${key}]: value "${value}" not found in ${source}`);
      failures += 1;
    } else {
      videoChecked += 1;
    }
  }
}

if (failures > 0) {
  process.exit(1);
}
console.log(
  `Claims check passed: ${sourceChecked}/${sourceChecked} site source docs, ${siteChecked}/${siteChecked} site rendered values, and ${videoChecked}/${videoChecked} video-studio claims verified.`
);

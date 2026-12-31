// Which locked crates are younger than a few days, and, with --fix, back to the newest release old enough.
//
// Some networks sit behind a supply chain proxy that hides releases younger than a day or so, and a fresh release is
// also the riskiest one to take, so the lockfile keeps only releases that have been out for a while.
//
//   bun scripts/fresh-crates.ts [--days 3] [--fix]
//
// The crates.io API asks for no more than a request a second and a User-Agent that says who asks.

import { $ } from "bun"

const at = process.argv.indexOf("--days")
const days = Number((at > -1 && process.argv[at + 1]) || 3)
const fix = process.argv.includes("--fix")
const cutoff = Date.now() - days * 86_400_000
const headers = { "user-agent": "mmate fresh-crates (https://github.com/felipecrs/mmate)" }
const pause = () => new Promise((r) => setTimeout(r, 1100))

type Locked = { name: string; version: string; source?: string }
const lock = Bun.TOML.parse(await Bun.file("Cargo.lock").text()) as { package: Locked[] }
const registry = lock.package.filter((p) => p.source?.startsWith("registry+"))

async function versions(name: string): Promise<{ num: string; created_at: string; yanked: boolean }[]> {
  const res = await fetch(`https://crates.io/api/v1/crates/${name}/versions`, { headers })
  if (!res.ok) throw new Error(`${name}: ${res.status}`)
  return ((await res.json()) as { versions: { num: string; created_at: string; yanked: boolean }[] }).versions
}

// The versions API lists every release of a crate at once, so one request covers it.
const fresh: { name: string; version: string; hours: number; older?: string }[] = []
for (const p of registry) {
  const all = await versions(p.name)
  await pause()
  const mine = all.find((v) => v.num === p.version)
  if (!mine || Date.parse(mine.created_at) <= cutoff) continue
  // The newest release old enough that is still compatible with the one locked (same major, or same minor below 1.0).
  const [major, minor] = p.version.split(".")
  const compatible = (v: string) => {
    const [m, n] = v.split(".")
    return m === major && (major !== "0" || n === minor)
  }
  const older = all
    .filter((v) => !v.yanked && !v.num.includes("-") && compatible(v.num) && Date.parse(v.created_at) <= cutoff)
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at))[0]?.num
  fresh.push({ name: p.name, version: p.version, hours: Math.round((Date.now() - Date.parse(mine.created_at)) / 3_600_000), older })
}

if (fresh.length === 0) console.log(`Every locked crate has been out for more than ${days} days.`)
for (const f of fresh) console.log(`${f.name} ${f.version} is ${f.hours} h old${f.older ? `; ${f.older} is old enough` : "; no older compatible release"}`)

if (fix) {
  for (const f of fresh.filter((f) => f.older)) {
    const result = await $`cargo update -p ${f.name}@${f.version} --precise ${f.older}`.nothrow().quiet()
    console.log(result.exitCode === 0 ? `${f.name} -> ${f.older}` : `${f.name}: cargo kept ${f.version} (${result.stderr.toString().trim().split("\n").at(-1)})`)
  }
}
process.exit(fresh.length > 0 && !fix ? 1 : 0)

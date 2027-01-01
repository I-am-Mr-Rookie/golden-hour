import crypto from 'node:crypto'
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import * as esbuild from 'esbuild'
import { BANKS, initialCases, initialDocuments, initialNotices, initialUsers } from './data.mjs'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const dist = path.join(root, 'dist')
const port = Number(process.env.PORT || 5173)
const COOKIE = 'gh_demo_session'
const SESSION_AGE = 8 * 60 * 60
const bankSet = new Set(BANKS)

// Mutable in-memory state for the demo session.
const users = structuredClone(initialUsers)
const cases = structuredClone(initialCases)
const notices = structuredClone(initialNotices)
const documents = structuredClone(initialDocuments)
const sessions = new Map()
let nextUserId = Math.max(0, ...users.map(u => u.id)) + 1
let nextNoticeId = Math.max(0, ...notices.map(n => n.id)) + 1
let nextCorrectionId = 1

const clone = v => structuredClone(v)
const isBank = code => typeof code === 'string' && bankSet.has(code)

function sendJson(res, status, data, headers = {}) {
  const body = JSON.stringify(data)
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
    'X-Content-Type-Options': 'nosniff',
    ...headers,
  })
  res.end(body)
}

function sendError(res, status, code, message) {
  sendJson(res, status, { error: code, message })
}

function sendFile(res, filePath, contentType) {
  fs.readFile(filePath, (err, data) => {
    if (err) {
      res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' })
      res.end('Not found')
      return
    }
    res.writeHead(200, {
      'Content-Type': contentType,
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
    })
    res.end(data)
  })
}

async function readJson(req) {
  const chunks = []
  let size = 0
  for await (const chunk of req) {
    size += chunk.length
    if (size > 16 * 1024) throw { status: 413, code: 'BODY_TOO_LARGE', message: 'The request body is too large.' }
    chunks.push(chunk)
  }
  const raw = Buffer.concat(chunks).toString('utf8')
  if (!raw) throw { status: 400, code: 'INVALID_BODY', message: 'Send a JSON object with the required fields.' }
  let parsed
  try {
    parsed = JSON.parse(raw)
  } catch {
    throw { status: 400, code: 'INVALID_BODY', message: 'Send a JSON object with the required fields.' }
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw { status: 400, code: 'INVALID_BODY', message: 'Send a JSON object with the required fields.' }
  }
  return parsed
}

function cleanText(value, max) {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > max || trimmed.includes('\0')) return null
  return trimmed
}

function cleanEmail(value) {
  const trimmed = cleanText(value, 254)
  if (!trimmed) return null
  const at = trimmed.indexOf('@')
  if (at <= 0 || at === trimmed.length - 1 || trimmed.includes('@', at + 1)) return null
  if (!/^[\x21-\x7e]+$/.test(trimmed)) return null
  return trimmed.toLowerCase()
}

function getSessionUser(req) {
  const header = req.headers.cookie || ''
  for (const part of header.split(';')) {
    const eq = part.indexOf('=')
    if (eq === -1) continue
    const name = part.slice(0, eq).trim()
    const token = part.slice(eq + 1).trim()
    if (name === COOKIE && sessions.has(token)) {
      const userId = sessions.get(token)
      const user = users.find(u => u.id === userId)
      if (user && user.status !== 'suspended') return { token, user }
    }
  }
  return null
}

function publicUser(u) {
  return { role: u.role, bank: u.bank, status: u.status, email: u.email }
}

function cookieHeader(token, age) {
  return `${COOKIE}=${token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=${age}`
}

function requireSession(req, res) {
  const found = getSessionUser(req)
  if (!found) {
    sendError(res, 401, 'SIGN_IN_REQUIRED', 'Sign in to continue.')
    return null
  }
  return found.user
}

function requireApproved(req, res) {
  const user = requireSession(req, res)
  if (!user) return null
  if (user.status !== 'approved') {
    sendError(res, 403, 'FORBIDDEN', 'Your portal account cannot access this.')
    return null
  }
  return user
}

function requireAdmin(req, res) {
  const user = requireApproved(req, res)
  if (!user) return null
  if (user.bank !== null) {
    sendError(res, 403, 'FORBIDDEN', 'Your portal account cannot access this.')
    return null
  }
  return user
}

function requireOfficer(req, res) {
  const user = requireApproved(req, res)
  if (!user) return null
  if (!user.bank) {
    sendError(res, 403, 'FORBIDDEN', 'Your portal account cannot access this.')
    return null
  }
  return user
}

function pickScalars(obj, keys) {
  const out = {}
  for (const key of keys) {
    const v = obj[key]
    if (v !== undefined && (v === null || typeof v !== 'object')) out[key] = v
  }
  return out
}

function numCost(obj, key) {
  const v = obj[key]
  return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0
}

// Mirrors src/portal/records.rs project() so banks only see what the real backend allows.
function projectCase(record, scope, mayLink) {
  const output = pickScalars(record, ['run', 'status', 'outcome', 'urgent', 'unsure', 'stolen', 'frozen', 'cash_out'])
  output.id = record.id
  output.banks = (record.banks || []).filter(isBank)
  const mine = entry => scope === null || scope === (isBank(entry.bank) ? entry.bank : null)

  output.callers = (record.callers || [])
    .filter(mine)
    .map(entry => pickScalars(entry, ['name', 'bank', 'message', 'language', 'at']))

  output.talk = (record.talk || [])
    .filter(mine)
    .map(entry => {
      const turn = pickScalars(entry, ['at', 'bank', 'from', 'text'])
      turn.evidence = (entry.evidence || []).filter(v => typeof v === 'string')
      return turn
    })

  output.accounts = (record.accounts || [])
    .filter(entry => scope === null || isBank(entry.bank))
    .map(entry => {
      if (mine(entry)) {
        const acct = pickScalars(entry, ['bank', 'account', 'role', 'frozen'])
        acct.why = (entry.why || []).filter(v => typeof v === 'string')
        acct.evidence = (entry.evidence || []).filter(v => typeof v === 'string')
        return acct
      }
      return pickScalars(entry, ['bank', 'role', 'frozen'])
    })

  const steps = (record.steps || [])
    .filter(mine)
    .map(entry => {
      const step = pickScalars(entry, [
        'n', 'at', 'bank', 'kind', 'title', 'result', 'reason', 'unsure',
        'model', 'input_tokens', 'output_tokens', 'cached_tokens', 'estimated', 'cost_usd',
      ])
      step.documents = (entry.documents || []).filter(v => typeof v === 'string')
      step.evidence = (entry.evidence || []).filter(v => typeof v === 'string')
      return step
    })

  output.llm_cost_usd = scope !== null
    ? steps.reduce((sum, s) => sum + numCost(s, 'cost_usd'), 0)
    : numCost(record, 'llm_cost_usd')
  output.steps = steps

  output.freezes = (record.freezes || [])
    .filter(entry => scope === null || isBank(entry.bank))
    .map(entry =>
      mine(entry)
        ? pickScalars(entry, ['id', 'bank', 'account', 'at', 'amount', 'status', 'basis', 'kind'])
        : pickScalars(entry, ['bank', 'at', 'amount', 'status'])
    )

  output.money = (record.money || []).flatMap(entry => {
    if (scope === null) {
      return [pickScalars(entry, ['from', 'to', 'from_bank', 'to_bank', 'amount', 'at', 'ref'])]
    }
    const from = isBank(entry.from_bank) ? entry.from_bank : null
    const to = isBank(entry.to_bank) ? entry.to_bank : null
    if (!from && !to) return []
    const leg = pickScalars(entry, ['amount', 'at'])
    if (from) leg.from_bank = from
    if (to) leg.to_bank = to
    for (const [key, bank] of [['from', from], ['to', to]]) {
      const value = entry[key]
      if (typeof value === 'string' && (scope === bank || (!bank && value === 'CASH'))) {
        leg[key] = value
      }
    }
    if (from === scope && to === scope && typeof entry.ref === 'string') {
      leg.ref = entry.ref
    }
    return [leg]
  })

  output.linked = (record.linked || []).filter(id => typeof id === 'string' && mayLink(id))
  output.corrections = (record.corrections || [])
    .filter(c => scope === null || c.bank === scope)
    .map(c => ({ id: c.id, bank: c.bank, reason: c.reason }))

  return output
}

function visibleCases(scope) {
  return scope === null ? cases : cases.filter(c => Array.isArray(c.banks) && c.banks.includes(scope))
}

function parseNumericId(raw) {
  if (!/^\d+$/.test(raw)) return null
  const n = Number(raw)
  return Number.isSafeInteger(n) && n > 0 ? n : null
}

async function handleApi(req, res, pathname) {
  const method = req.method || 'GET'

  if (pathname === '/api/login') {
    if (method !== 'POST') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const body = await readJson(req)
    const email = cleanEmail(body.email)
    const password = typeof body.password === 'string' ? body.password : ''
    if (!email || !password || password.length > 128) {
      return sendError(res, 401, 'SIGN_IN_REQUIRED', 'Sign in to continue.')
    }
    const user = users.find(u => u.email === email)
    if (!user) return sendError(res, 401, 'SIGN_IN_REQUIRED', 'Sign in to continue.')
    if (user.status === 'suspended') return sendError(res, 403, 'FORBIDDEN', 'Your portal account cannot access this.')
    const token = crypto.randomBytes(32).toString('hex')
    sessions.set(token, user.id)
    return sendJson(res, 200, publicUser(user), { 'Set-Cookie': cookieHeader(token, SESSION_AGE) })
  }

  if (pathname === '/api/signup') {
    if (method !== 'POST') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const body = await readJson(req)
    const bank = body.bank
    const email = cleanEmail(body.email)
    const password = typeof body.password === 'string' ? body.password : ''
    if (!isBank(bank) || !email || password.length < 12 || password.length > 128 || !password.trim()) {
      return sendError(res, 400, 'INVALID_VALUE', 'Check the fields and try again.')
    }
    if (users.some(u => u.email === email)) {
      return sendError(res, 409, 'CONFLICT', 'An account already uses this email or approved bank.')
    }
    const user = { id: nextUserId++, role: 'bank', bank, status: 'pending', email }
    users.push(user)
    const token = crypto.randomBytes(32).toString('hex')
    sessions.set(token, user.id)
    return sendJson(res, 200, publicUser(user), { 'Set-Cookie': cookieHeader(token, SESSION_AGE) })
  }

  if (pathname === '/api/me') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const user = requireSession(req, res)
    if (!user) return
    return sendJson(res, 200, publicUser(user))
  }

  if (pathname === '/api/logout') {
    if (method !== 'POST') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const found = getSessionUser(req)
    if (found) sessions.delete(found.token)
    return sendJson(res, 200, { ok: true }, { 'Set-Cookie': cookieHeader('', 0) })
  }

  if (pathname === '/api/banks') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    if (!requireAdmin(req, res)) return
    const list = users
      .filter(u => u.role === 'bank')
      .sort((a, b) => a.bank.localeCompare(b.bank) || a.id - b.id)
      .map(u => ({ id: u.id, bank: u.bank, email: u.email, status: u.status }))
    return sendJson(res, 200, { banks: list })
  }

  const bankMatch = pathname.match(/^\/api\/banks\/([^/]+)$/)
  if (bankMatch) {
    if (method !== 'PATCH') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    if (!requireAdmin(req, res)) return
    const id = parseNumericId(decodeURIComponent(bankMatch[1]))
    if (!id) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
    const body = await readJson(req)
    if (body.status !== 'approved' && body.status !== 'suspended') {
      return sendError(res, 400, 'INVALID_VALUE', 'Check the fields and try again.')
    }
    const target = users.find(u => u.id === id && u.role === 'bank')
    if (!target) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
    target.status = body.status
    if (target.status === 'suspended') {
      for (const [token, uid] of sessions.entries()) {
        if (uid === target.id) sessions.delete(token)
      }
    }
    return sendJson(res, 200, { id: target.id, bank: target.bank, email: target.email, status: target.status })
  }

  if (pathname === '/api/event-failures') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    if (!requireAdmin(req, res)) return
    return sendJson(res, 200, { failures: [] })
  }

  if (pathname === '/api/ai/status') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    if (!requireAdmin(req, res)) return
    return sendJson(res, 200, {
      enabled: true,
      primary: { provider: 'openai', mode: 'official', small_model: 'gpt-6-luna', strong_model: 'gpt-6' },
      backup: { provider: 'meta', model: 'ember-1.1' },
    })
  }

  if (pathname === '/api/cases') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const user = requireApproved(req, res)
    if (!user) return
    const scope = user.bank
    const rows = visibleCases(scope)
    const ids = new Set(rows.map(r => r.id))
    const failures = []
    let totalCost = 0
    const projected = rows.map(row => {
      const view = projectCase(row, scope, id => ids.has(id))
      totalCost += numCost(view, 'llm_cost_usd')
      if (scope === null) {
        for (const step of view.steps) {
          if (step.result === 'FAILED' || step.result === 'ERROR' || step.result === 'REJECTED') {
            failures.push({
              ...pickScalars(step, ['bank', 'at', 'kind', 'result']),
              case_id: row.id,
            })
          }
        }
      }
      return view
    })
    return sendJson(res, 200, { cases: projected, total_cost_usd: Number(totalCost.toFixed(8)), failures })
  }

  const correctionMatch = pathname.match(/^\/api\/cases\/([^/]+)\/corrections$/)
  if (correctionMatch) {
    if (method !== 'POST') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const user = requireOfficer(req, res)
    if (!user) return
    const id = decodeURIComponent(correctionMatch[1])
    const body = await readJson(req)
    const reason = cleanText(body.reason, 2000)
    if (!reason) return sendError(res, 400, 'INVALID_VALUE', 'Check the fields and try again.')
    const target = cases.find(c => c.id === id && Array.isArray(c.banks) && c.banks.includes(user.bank))
    if (!target) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
    const entry = { id: nextCorrectionId++, bank: user.bank, reason }
    target.corrections.push(entry)
    return sendJson(res, 200, entry)
  }

  const caseMatch = pathname.match(/^\/api\/cases\/([^/]+)$/)
  if (caseMatch) {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const user = requireApproved(req, res)
    if (!user) return
    const scope = user.bank
    const id = decodeURIComponent(caseMatch[1])
    const rows = visibleCases(scope)
    const target = rows.find(c => c.id === id)
    if (!target) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
    const ids = new Set(rows.map(r => r.id))
    return sendJson(res, 200, projectCase(target, scope, linkedId => ids.has(linkedId)))
  }

  if (pathname === '/api/notices') {
    if (method === 'GET') {
      const user = requireOfficer(req, res)
      if (!user) return
      const list = notices
        .filter(n => n.bank === user.bank)
        .sort((a, b) => b.id - a.id)
        .map(n => ({ id: n.id, title: n.title, body: n.body }))
      return sendJson(res, 200, { notices: list })
    }
    if (method === 'POST') {
      const user = requireOfficer(req, res)
      if (!user) return
      const body = await readJson(req)
      const title = cleanText(body.title, 160)
      const text = cleanText(body.body, 4000)
      if (!title || !text) return sendError(res, 400, 'INVALID_VALUE', 'Check the fields and try again.')
      const item = { id: nextNoticeId++, bank: user.bank, title, body: text }
      notices.push(item)
      return sendJson(res, 200, { id: item.id, title: item.title, body: item.body })
    }
    return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
  }

  const noticeMatch = pathname.match(/^\/api\/notices\/([^/]+)$/)
  if (noticeMatch) {
    const id = parseNumericId(decodeURIComponent(noticeMatch[1]))
    if (method === 'PUT') {
      const user = requireOfficer(req, res)
      if (!user) return
      if (!id) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
      const body = await readJson(req)
      const title = cleanText(body.title, 160)
      const text = cleanText(body.body, 4000)
      if (!title || !text) return sendError(res, 400, 'INVALID_VALUE', 'Check the fields and try again.')
      const item = notices.find(n => n.id === id && n.bank === user.bank)
      if (!item) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
      item.title = title
      item.body = text
      return sendJson(res, 200, { id: item.id, title: item.title, body: item.body })
    }
    if (method === 'DELETE') {
      const user = requireOfficer(req, res)
      if (!user) return
      if (!id) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
      const index = notices.findIndex(n => n.id === id && n.bank === user.bank)
      if (index === -1) return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
      notices.splice(index, 1)
      return sendJson(res, 200, { ok: true })
    }
    return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
  }

  if (pathname === '/api/documents') {
    if (method !== 'GET') return sendError(res, 405, 'METHOD_NOT_ALLOWED', 'This route does not accept that method.')
    const user = requireApproved(req, res)
    if (!user) return
    const scope = user.bank
    const list = documents
      .filter(d => scope === null || d.issuer === 'CITY' || d.issuer === scope)
      .sort((a, b) => a.issuer.localeCompare(b.issuer) || a.title.localeCompare(b.title) || a.id.localeCompare(b.id))
      .map(d => clone(d))
    return sendJson(res, 200, { documents: list })
  }

  return sendError(res, 404, 'NOT_FOUND', 'This record is not available.')
}

async function start() {
  fs.mkdirSync(dist, { recursive: true })
  fs.copyFileSync(path.join(root, 'index.html'), path.join(dist, 'index.html'))

  const ctx = await esbuild.context({
    entryPoints: [path.join(root, 'desk.ts')],
    bundle: true,
    target: 'es2022',
    loader: { '.woff2': 'dataurl' },
    outdir: dist,
    plugins: [
      {
        name: 'demo-rebuild-log',
        setup(build) {
          build.onEnd(result => {
            if (result.errors.length) {
              console.error(`Demo build failed with ${result.errors.length} error(s).`)
            } else {
              console.log('Rebuilt desk.js and desk.css')
            }
          })
        },
      },
    ],
  })

  await ctx.rebuild()
  await ctx.watch()

  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url || '/', `http://localhost:${port}`)
      const pathname = url.pathname
      if (pathname.startsWith('/api/')) {
        await handleApi(req, res, pathname)
        return
      }
      if (pathname === '/' || pathname === '/index.html') {
        sendFile(res, path.join(root, 'index.html'), 'text/html; charset=utf-8')
        return
      }
      if (pathname === '/desk.js') {
        sendFile(res, path.join(dist, 'desk.js'), 'application/javascript; charset=utf-8')
        return
      }
      if (pathname === '/desk.css') {
        sendFile(res, path.join(dist, 'desk.css'), 'text/css; charset=utf-8')
        return
      }
      if (pathname === '/healthz') {
        res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' })
        res.end('ok')
        return
      }
      res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' })
      res.end('Not found')
    } catch (err) {
      if (err && typeof err.status === 'number') {
        sendError(res, err.status, err.code || 'ERROR', err.message || 'Request failed.')
        return
      }
      console.error(err)
      sendError(res, 500, 'INTERNAL_ERROR', 'Demo server error.')
    }
  })

  server.listen(port, () => {
    console.log(`Golden Hour demo running at http://localhost:${port}`)
    console.log('Sample accounts (use any password):')
    console.log('  Admin: admin@demo.local')
    console.log('  BCB:   bcb@demo.local')
    console.log('  NEON:  neon@demo.local')
    console.log('Watching desk.ts and desk.css for changes...')
  })

  const shutdown = async () => {
    server.close()
    await ctx.dispose()
    process.exit(0)
  }
  process.on('SIGINT', shutdown)
  process.on('SIGTERM', shutdown)
}

start().catch(err => {
  console.error(err)
  process.exit(1)
})

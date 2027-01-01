import '@fontsource/ibm-plex-sans/400.css'
import '@fontsource/ibm-plex-sans/500.css'
import '@fontsource/ibm-plex-sans/600.css'
import '@fontsource/ibm-plex-sans/700.css'
import '@fontsource-variable/anek-bangla'
import '@fontsource/ibm-plex-mono/400.css'
import '@fontsource/ibm-plex-mono/500.css'
import '@fontsource/ibm-plex-mono/600.css'
import './desk.css'

type Session = {role: 'admin'|'bank', bank: string|null, status: string, email: string}
type Bank = Session & {id:number}
type Notice = {id:number,title:string,body:string}
type Documents = {documents:{id:string,title:string,issuer:string,body:string|null}[]}
type EventFailure = {run_id?:string|number,n?:number,at?:string,bank?:string,event_id?:string,kind?:string,error?:string,reason?:string,status?:string}
type AiStatusInfo = {
  enabled:boolean,
  reason?:string,
  primary?:{provider?:string,mode?:string,small_model?:string,strong_model?:string|null},
  backup?:{provider?:string,model?:string}|null
}
type Step = {n:number,at:string,kind:string,title:string,result:string,reason:string,documents:string[],evidence:string[],unsure?:string,model?:string,cost_usd?:number,bank?:string,repeat_count?:number}
type Caller = {name?:string,bank?:string,message?:string,language?:string,at?:string}
type TalkTurn = {at?:string,bank?:string,from:string,text:string,evidence?:string[]}
type AccountNode = {bank:string,account?:string,role:string,why?:string[],evidence?:string[],frozen?:number}
type MoneyLeg = {from?:string,to?:string,from_bank?:string,to_bank?:string,amount:number,at:string,ref?:string}
type Freeze = {id?:string,bank:string,account?:string,amount:number,status:string,basis?:string,kind?:string,at?:string}
type RecordView = {
  id:string, run:string, status:string, outcome:string|null, urgent:boolean, unsure:boolean,
  banks:string[], stolen:number, frozen:number, cash_out:number, llm_cost_usd:number,
  callers?:Caller[], talk?:TalkTurn[], accounts?:AccountNode[], steps:Step[],
  freezes:Freeze[], money:MoneyLeg[], linked:string[], corrections:{bank:string,reason:string}[]
}
type Queue = {cases:RecordView[], total_cost_usd:number, failures?:{case_id?:string,at?:string,bank?:string,kind:string,result:string}[]}

const main = document.querySelector('main')!
const brandMark = '<svg width="24" height="24" viewBox="0 0 26 26" aria-hidden="true"><rect width="26" height="26" rx="6" fill="#22AD01"/><path d="M5.5 17h15M7.5 14a5.5 5.5 0 0 1 11 0M13 5.5v2" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" fill="none"/></svg>'
const brand = `<strong class="brand">${brandMark}<span>Golden Hour</span></strong>`

const NAV_ICONS: Record<string,string> = {
  Cases:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 9.5 12 3l9 6.5V20a1 1 0 0 1-1 1h-5.5v-6.5h-5V21H4a1 1 0 0 1-1-1z"/></svg>',
  Failures:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.7 21a2 2 0 0 1-3.4 0"/></svg>',
  Banks:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 9h10M7 13h6"/></svg>',
  Notices:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.7 21a2 2 0 0 1-3.4 0"/></svg>',
  Documents:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6M8 13h8M8 17h5"/></svg>',
}
const ICON_SEARCH = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>'
const ICON_DOC = '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6"/></svg>'
const ICON_ARROW_DOWN = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 5v14"/><path d="m19 12-7 7-7-7"/></svg>'

const esc = (v:unknown) => String(v ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;')
const cost = (n?:number) => Number.isFinite(n) ? '$'+Number(n).toLocaleString('en-US',{minimumFractionDigits:2,maximumFractionDigits:8}) : 'Not reported'
const amount = (n:unknown) => typeof n==='number' && Number.isFinite(n) ? 'BDT '+n.toLocaleString('en-IN') : 'Not reported'

const STATUS_LABELS: Record<string,string> = {
  OPEN:'Open', CLOSED:'Closed', RUN_ENDED:'Closed', LOST:'Lost', RECOVERED:'Frozen in full',
  PARTIAL:'Partially frozen', REJECTED:'Refused', RELEASED:'Released',
  RELEASE_REFUSED:'Release refused', DUPLICATE:'Duplicate',
  RELEASED_TO_VICTIM:'Frozen', ACTIVE:'Held', UNDER_REVIEW:'Under review', WAITING:'Waiting',
  CONFIRMED:'Confirmed', FROZEN:'Frozen', FAILED:'Failed', CLEAR:'Clear',
  NO_FREEZE:'Refused', SENT:'Sent', UNSURE:'Unsure',
  FULL:'Full freeze', PERMANENT:'Permanent freeze', TEMPORARY:'Temporary hold',
  ACCEPTED:'Accepted', APPROVED:'Approved', REFUSED:'Refused', VERIFIED:'Verified',
  HELD:'Withheld', PENDING:'Pending', RETRYING:'Retrying', WATCHING:'Watching',
  CAUTION:'Prior correction', UNVERIFIED:'Claim logged', QUEUED:'Queued',
  AVAILABLE:'Received', LATER:'Waiting on caller', MISSING:'Unavailable',
  REQUEST_FREEZE:'Freeze request', CONFIRM_FREEZE:'Confirm freeze', RELEASE_FREEZE:'Release freeze',
  HOLD_REVIEW:'Hold review', RULE_CHANGE:'Rule change', ASK_CALLER:'Ask caller',
  WATCH_ACCOUNT:'Watch account', ESCALATE:'Escalation', GUARD:'Guard check', JUDGE:'Judgment'
}
function label(v?:string|null){
  if(!v)return ''
  const key=String(v).toUpperCase()
  if(STATUS_LABELS[key])return STATUS_LABELS[key]
  const clean=String(v).replaceAll('_',' ').toLowerCase()
  return clean.charAt(0).toUpperCase()+clean.slice(1)
}
const words = (v:unknown) => esc(label(v==null?'':String(v)))

function statusTone(v?:string|null){
  const k=String(v||'').toUpperCase()
  if(['RECOVERED','FROZEN','CONFIRMED','ACTIVE','RELEASED_TO_VICTIM','APPROVED','ACCEPTED','VERIFIED','CLEAR'].includes(k))return 'green'
  if(['OPEN','WAITING','PARTIAL','IN_PROGRESS','WATCHING','AVAILABLE'].includes(k))return 'purple'
  if(['FAILED','LOST','ERROR','SUSPENDED','REJECTED','REFUSED','RELEASE_REFUSED','NO_FREEZE','DENIED','DECLINED'].includes(k))return 'red'
  if(['UNSURE','PENDING','UNDER_REVIEW','CAUTION','HELD','RETRYING','LATER'].includes(k))return 'amber'
  return 'neutral'
}

function shortTime(raw?:string){
  if(!raw)return ''
  const iso=raw.match(/T(\d{2}:\d{2})/)
  if(iso)return iso[1]
  const hms=raw.match(/^(\d{2}:\d{2}):\d{2}/)
  if(hms)return hms[1]
  return raw.trim()
}
function extractDate(c:RecordView){
  const samples=[
    ...(c.callers||[]).map(x=>x.at),
    ...(c.talk||[]).map(x=>x.at),
    ...(c.money||[]).map(x=>x.at),
    ...(c.freezes||[]).map(x=>x.at),
    ...(c.steps||[]).map(x=>x.at),
  ]
  for(const s of samples){
    const m=s?.match(/^(\d{4})-(\d{2})-(\d{2})/)
    if(m){
      const d=new Date(Number(m[1]),Number(m[2])-1,Number(m[3]))
      return d.toLocaleDateString('en-GB',{day:'numeric',month:'short',year:'numeric'})
    }
  }
  return ''
}
function initials(name?:string){
  const clean=(name||'GH').replace(/\(.*?\)/g,'').trim()
  const parts=clean.split(/\s+/).filter(Boolean)
  if(parts.length>=2)return (parts[0][0]+parts[1][0]).toUpperCase()
  return clean.slice(0,2).toUpperCase()
}

const ROLE_META: Record<string,{label:string,cls:string}> = {
  CALLER:{label:'Caller',cls:'role-caller'},
  SUSPECTED:{label:'Suspected thief',cls:'role-suspected'},
  PASSED:{label:'Passed through',cls:'role-passed'},
  ORDINARY:{label:'Ordinary shop',cls:'role-ordinary'},
  UNSURE:{label:'Unsure',cls:'role-unsure'},
  CASH:{label:'Cash',cls:'role-cash'},
}
function roleInfo(role?:string){
  const key=String(role||'UNSURE').toUpperCase()
  return ROLE_META[key] || {label:'Unsure',cls:'role-unsure'}
}

function title(c:RecordView){
  const first=c.money?.[0]
  const route=first?.from_bank&&first.to_bank ? first.from_bank+' to '+first.to_bank : c.banks?.join(' / ')
  return esc(route||c.id)+(c.stolen>0?' · '+amount(c.stolen):'')
}
const hint = (s:string) => `<p class="hint">${s}</p>`
const button = (action:string,labelText:string,value:unknown='',cls='') => `<button type="button" class="${cls}" data-do="${action}" value="${esc(value)}">${esc(labelText)}</button>`
const url = (id:string) => '/cases/'+encodeURIComponent(id)

function isCorrectionStep(s:Step){
  return String(s.result||'').toUpperCase()==='CAUTION' || /earlier correction/i.test(s.title||'')
}
function hasAppliedCorrection(c:RecordView){
  return (c.steps||[]).some(isCorrectionStep)
}

let user:Session|null=null, page='Cases', filter='All', searchQuery='', selected='', queue:Queue={cases:[],total_cost_usd:0}
let activeCase:RecordView|null=null, showAllSteps=false
let busy=false, polling=false, livePoll=true, pollTimer:number|undefined
let lastQueueKey='', lastCaseKey='', lastEvFailKey='', lastAiKey=''

function stopPoll(){
  if(pollTimer!==undefined){clearInterval(pollTimer);pollTimer=undefined}
}
function syncPoll(){
  stopPoll()
  if(!livePoll||user?.status!=='approved')return
  pollTimer=window.setInterval(()=>{
    if(busy||polling||document.hidden||document.querySelector('dialog[open]'))return
    const tag=document.activeElement?.tagName
    if(tag==='INPUT'||tag==='TEXTAREA'||tag==='SELECT')return
    const draft=document.querySelector<HTMLTextAreaElement>('#correction textarea')
    if(draft&&draft.value.trim())return
    if(page==='Cases'||page==='Failures')void silentRefresh()
  },10000)
}

class Failure extends Error {
  constructor(readonly status:number,message:string){super(message)}
}
async function api<T>(path:string,method='GET',body?:unknown):Promise<T>{
  const r=await fetch('/api'+path,{method,cache:'no-store',signal:AbortSignal.timeout(15000),
    headers:body?{'Content-Type':'application/json'}:{},body:JSON.stringify(body)})
  const data=await r.json().catch(()=>null)
  if(!r.ok || !data) throw new Failure(r.status,data?.message || 'The portal is unavailable. Try again.')
  return data
}
function alertText(message:string){
  const box=document.querySelector<HTMLElement>('[role=alert]')!
  box.textContent=message
  box.scrollIntoView({block:'nearest'})
}

function signIn(join=false){
  stopPoll()
  user=null
  selected=''
  activeCase=null
  showAllSteps=false
  filter='All'
  searchQuery=''
  page='Cases'
  queue={cases:[],total_cost_usd:0}
  lastQueueKey=lastCaseKey=lastEvFailKey=lastAiKey=''
  main.innerHTML=`<div class="auth-shell">
    <div class="auth-bar">
      ${brand}
      <div class="auth-switch">
        <span>${join?'Already have access?':'Need bank access?'}</span>
        ${button(join?'login':'signup',join?'Back to sign in':'Request bank access','','auth-link')}
      </div>
    </div>
    <div class="auth-body">
      <section class="auth-box">
        <h1>${join?'Request bank access':'Sign in'}</h1>
        ${hint(join?'An administrator must approve your request.':'Use your bank or administrator account.')}
        <form id="${join?'signup':'login'}">
          ${join?'<label>Bank<select name="bank" required><option value="">Select a bank</option><option value="BCB">Byte City Bank</option><option value="DOEL">Doel Wallet</option><option value="NEON">Neon Bank</option><option value="OHB">Old Harbour Bank</option><option value="SKY">Skyline Bank</option></select></label>':''}
          <label>Email<input type="email" name="email" autocomplete="username" placeholder="name@bank.local" required></label>
          <label>Password<input type="password" name="password" autocomplete="${join?'new':'current'}-password" placeholder="Enter your password" required></label>
          ${join?hint('Password length: 12 to 128 bytes.'):''}
          <div role="alert"></div>
          <button class="auth-submit">${join?'Request approval':'Sign in'}</button>
        </form>
      </section>
    </div>
  </div>`
}

function updateBreadcrumb(caseId=''){
  const crumb=document.querySelector('.head-crumb')
  if(!crumb||!user)return
  if(user.status!=='approved'){
    crumb.innerHTML='<b>Bank access</b>'
    return
  }
  crumb.innerHTML=caseId
    ? `<span class="crumb-muted">${esc(page)}</span><span class="crumb-sep">/</span><b>${esc(caseId)}</b>`
    : `<b>${esc(page)}</b>`
}

function shell(){
  const u=user!
  const active=u.status==='approved'
  const openCount=queue.cases.filter(c=>c.status==='OPEN').length
  const primaryTabs=u.role==='admin'?['Cases','Failures']:['Cases']
  const workspaceTabs=u.role==='admin'?['Banks','Documents']:['Notices','Documents']
  const navBtn=(t:string)=>{
    const badge=t==='Cases'&&openCount?`<span class="nav-pill red" aria-hidden="true">${openCount}</span>`:(t==='Documents'?'<span class="nav-pill new" aria-hidden="true">RULES</span>':'')
    return `<button type="button" class="${t===page?'current':''}" data-do="nav" value="${esc(t)}" aria-label="${esc(t)}">${NAV_ICONS[t]||''}<span class="nav-text">${esc(t)}</span>${badge}</button>`
  }
  const crumbHtml=active
    ? (selected?`<span class="crumb-muted">${esc(page)}</span><span class="crumb-sep">/</span><b>${esc(selected)}</b>`:`<b>${esc(page)}</b>`)
    : '<b>Bank access</b>'

  main.innerHTML=`<div class="desk">
    <aside>
      <div class="aside-brand">
        ${brandMark}
        <span class="ws-name">Golden Hour</span>
        <span class="ws-bank">${esc(u.bank||'Admin')}</span>
      </div>
      ${active?`<label class="side-search" aria-label="Search cases">${ICON_SEARCH}<input type="search" id="quick-search" placeholder="Search" value="${esc(searchQuery)}"><kbd>⌘K</kbd></label>`:''}
      <nav aria-label="Primary">${active?primaryTabs.map(navBtn).join(''):''}</nav>
      ${active?`<div class="nav-group-label">Workspace</div><nav aria-label="Workspace">${workspaceTabs.map(navBtn).join('')}</nav>`:''}
      <footer>
        <div class="foot-user">
          <span class="foot-av">${esc(initials(u.bank||u.email))}</span>
          <div class="foot-meta"><b>${esc(u.bank||'Administrator')}</b><small>${esc(u.email)}</small></div>
        </div>
        ${button('logout','Sign out','','foot-out')}
      </footer>
    </aside>
    <div class="surface">
      <header>
        <div class="head-crumb">${crumbHtml}</div>
        <div class="head-actions">
          ${active&&(page==='Cases'||page==='Failures')?`<button type="button" class="live-btn ${livePoll?'on':''}" data-do="live" aria-pressed="${livePoll}"><i aria-hidden="true"></i>${livePoll?'Live · 10s':'Live off'}</button>`:''}
          ${button('refresh',active?'Refresh':'Check status','','top-btn')}
          <span class="top-av" aria-hidden="true">${esc(initials(u.bank||u.email))}</span>
        </div>
      </header>
      <div role="alert"></div>
      <div id="view">${active?hint('Loading records…'):`<article class="single-col"><div class="panel"><h1>${u.status==='pending'?'Waiting for approval':'Access suspended'}</h1>${hint('Only an administrator can approve bank access.')}</div></article>`}</div>
    </div>
  </div>`
}
const view=()=>document.getElementById('view')!

function updateNavBadge(){
  const openCount=queue.cases.filter(c=>c.status==='OPEN').length
  const btn=document.querySelector('nav button[value="Cases"]')
  if(!btn)return
  const existing=btn.querySelector('.nav-pill')
  if(openCount){
    if(existing)existing.textContent=String(openCount)
    else btn.insertAdjacentHTML('beforeend',`<span class="nav-pill red" aria-hidden="true">${openCount}</span>`)
  }else if(existing)existing.remove()
}

function renderAiStatusBody(info:AiStatusInfo|null){
  if(!info)return hint('AI configuration status is unavailable.')
  if(!info.enabled){
    return `<div class="list-row"><div class="row-left"><span class="mono-sq red">AI</span><div><b>AI degraded</b><small>${esc(info.reason||'No active model provider configured.')}</small></div></div><span class="dot-pill amber">Degraded</span></div>`
  }
  const primary=info.primary
  const backup=info.backup
  const models=[primary?.small_model,primary?.strong_model].filter(Boolean).join(' · ')
  return `<div class="ai-grid">
    <div class="ai-kv"><span>Status</span><span class="dot-pill green">Online</span></div>
    <div class="ai-kv"><span>Primary</span><b>${esc(primary?.provider||'Active')}${primary?.mode?` (${esc(primary.mode)})`:''}</b>${models?`<small class="mono">${esc(models)}</small>`:''}</div>
    <div class="ai-kv"><span>Backup</span><b>${esc(backup?.model||backup?.provider||'None configured')}</b></div>
  </div>`
}

function renderEventFailuresBody(failures:EventFailure[]|undefined){
  if(!failures?.length)return hint('No event delivery failures.')
  return failures.map(f=>`<section class="list-row">
    <div class="row-left"><span class="mono-sq red">${esc((f.bank||'EV').slice(0,2))}</span><div><b>${esc(f.kind||f.event_id||'Event')}</b><small>${esc([f.run_id!=null?'Run '+f.run_id:'',f.n!=null?'#'+f.n:'',f.bank,shortTime(f.at),f.error||f.reason].filter(Boolean).join(' · '))}</small></div></div>
    <span class="dot-pill red">${esc(label(f.status||'FAILED'))}</span>
  </section>`).join('')
}

function renderFailedStepsBody(){
  return queue.failures?.map(f=>`<section class="list-row">
    <div class="row-left"><span class="mono-sq red">${esc((f.bank||'ER').slice(0,2))}</span><div><b>${esc(label(f.kind))}</b><small>${esc([f.bank,shortTime(f.at)].filter(Boolean).join(' · '))}</small></div></div>
    <div class="row-right"><span class="dot-pill red">${esc(label(f.result))}</span>${f.case_id?button('case',f.case_id,f.case_id,'soft-btn'):''}</div>
  </section>`).join('')||hint('No failures recorded.')
}

async function fetchFailuresExtras(silent=false){
  const [evRes, aiRes] = await Promise.allSettled([
    api<{failures:EventFailure[]}>('/event-failures'),
    api<AiStatusInfo>('/ai/status')
  ])
  if(evRes.status==='fulfilled'){
    const key=JSON.stringify(evRes.value.failures||[])
    if(!silent||key!==lastEvFailKey){
      lastEvFailKey=key
      const box=document.getElementById('ev-fail-list')
      if(box)box.innerHTML=renderEventFailuresBody(evRes.value.failures)
    }
  }else if(!silent){
    const box=document.getElementById('ev-fail-list')
    if(box)box.innerHTML=hint('Could not load event delivery failures.')
  }
  if(aiRes.status==='fulfilled'){
    const key=JSON.stringify(aiRes.value)
    if(!silent||key!==lastAiKey){
      lastAiKey=key
      const box=document.getElementById('ai-status-box')
      if(box)box.innerHTML=renderAiStatusBody(aiRes.value)
    }
  }else if(!silent){
    const box=document.getElementById('ai-status-box')
    if(box)box.innerHTML=renderAiStatusBody(null)
  }
}

async function silentRefresh(){
  if(polling||busy||!user||user.status!=='approved')return
  polling=true
  try{
    const nextQueue=await api<Queue>('/cases')
    const qKey=JSON.stringify(nextQueue)
    const queueChanged=qKey!==lastQueueKey
    if(queueChanged){
      queue=nextQueue
      lastQueueKey=qKey
      updateNavBadge()
    }
    if(page==='Failures'){
      if(queueChanged){
        const stepBox=document.getElementById('step-fail-list')
        if(stepBox)stepBox.innerHTML=renderFailedStepsBody()
      }
      await fetchFailuresExtras(true)
      return
    }
    if(page==='Cases'){
      if(queueChanged)patchQueuePane(false)
      if(selected){
        const nextCase=await api<RecordView>(url(selected))
        const cKey=JSON.stringify(nextCase)
        if(cKey!==lastCaseKey){
          lastCaseKey=cKey
          activeCase=nextCase
          const detailEl=document.getElementById('detail')
          if(detailEl){
            const prevScroll=detailEl.scrollTop
            detailEl.innerHTML=button('back','Back to cases','','back')+detail(nextCase,true)
            detailEl.scrollTop=prevScroll
          }
        }
      }
    }
  }catch(e){
    const status=e instanceof Failure?e.status:0
    if(status===401||status===403){
      signIn()
      alertText(status===401?'Your session ended. Sign in again.':(e instanceof Failure?e.message:'Access denied.'))
    }
  }finally{
    polling=false
  }
}

async function load(){
  shell()
  if(user?.status!=='approved'){stopPoll();return}
  syncPoll()
  if(page==='Banks'){
    const {banks}=await api<{banks:Bank[]}>('/banks')
    banks.sort((a,b)=>Number(b.status==='pending')-Number(a.status==='pending'))
    view().innerHTML=`<article class="single-col">
      <div class="page-head"><h1>Bank access</h1>${hint('Suspending access signs officers out. Case handling continues.')}</div>
      <div class="panel table-panel">
        ${banks.map(b=>`<section class="list-row">
          <div class="row-left"><span class="mono-sq">${esc(b.bank?.slice(0,2)||'BK')}</span><div><b>${esc(b.bank)}</b><small>${esc(b.email)}</small></div></div>
          <div class="row-right"><span class="dot-pill ${statusTone(b.status)}">${esc(label(b.status))}</span>${b.status==='approved'?button('suspend','Suspend',b.id,'soft-btn'):button('approve','Approve',b.id,'primary')}</div>
        </section>`).join('')||hint('No banks have requested access.')}
      </div>
    </article>`
  }else if(page==='Documents'){
    const {documents}=await api<Documents>('/documents')
    view().innerHTML=`<article class="single-col">
      <div class="page-head"><h1>Bank documents</h1>${hint('Read only. Issued by the banks and the city.')}</div>
      ${documents.length>3?'<input type="search" id="doc-search" class="doc-search" aria-label="Filter documents" placeholder="Filter by bank, ID, or title…">':''}
      <div class="panel" id="doc-list">${documents.map(d=>`<details data-doc="${esc((d.issuer+' '+d.id+' '+d.title).toLowerCase())}"><summary><span class="mono-tag">${esc(d.issuer)}</span><b>${esc(d.id)}</b><span>${esc(d.title)}</span></summary><p class="copy">${esc(d.body||'Only the document details are available.')}</p></details>`).join('')||hint('No documents available.')}</div>
    </article>`
  }else if(page==='Notices'){
    const {notices}=await api<{notices:Notice[]}>('/notices')
    view().innerHTML=`<article class="single-col">
      <div class="page-head"><h1>Bank notices</h1>${hint('These answers help customers. They cannot authorize a freeze.')}</div>
      <div class="panel">
        <details><summary><b>Add notice</b></summary>${noticeForm()}</details>
        ${notices.map(n=>`<details><summary><b>${esc(n.title)}</b></summary>${noticeForm(n)}</details>`).join('')||hint('No notices published.')}
      </div>
    </article>`
  }else{
    queue=await api<Queue>('/cases')
    lastQueueKey=JSON.stringify(queue)
    updateNavBadge()
    if(page==='Failures'){
      lastEvFailKey=''
      lastAiKey=''
      view().innerHTML=`<article class="single-col stack-lg">
        <div><div class="panel-head-row"><h2>AI service status</h2></div><div class="panel table-panel" id="ai-status-box">${hint('Checking AI configuration…')}</div></div>
        <div><div class="page-head"><h1>Failed actions</h1>${hint('Failed or rejected case actions across banks.')}</div><div class="panel table-panel" id="step-fail-list">${renderFailedStepsBody()}</div></div>
        <div><div class="panel-head-row"><h2>Event delivery failures</h2>${button('evfail','Check event failures','','soft-btn')}</div><div class="panel table-panel" id="ev-fail-list">${hint('Loading event failures…')}</div></div>
      </article>`
      await fetchFailuresExtras(false)
    }else await inbox(selected)
  }
}

function noticeForm(n?:Notice){
  return `<form data-id="${esc(n?.id)}" class="notice"><label>Title<input required name="title" value="${esc(n?.title)}"></label>
   <label>Answer<textarea required name="body">${esc(n?.body)}</textarea></label>
   <div class="form-actions"><button class="primary">${n?'Save changes':'Publish notice'}</button> ${n?button('delete','Remove',n.id,'soft-btn'):''}</div></form>`
}
function flags(c:RecordView){
  return (c.urgent?'<span class="dot-pill red">Urgent</span>':'')
    +(c.unsure?'<span class="dot-pill amber">Unsure</span>':'')
    +(hasAppliedCorrection(c)?'<span class="dot-pill amber">Prior correction</span>':'')
}
function casePriority(c:RecordView){
  const isOpen=c.status==='OPEN'
  if(isOpen&&c.urgent)return 0
  if(isOpen)return 1
  if(c.urgent)return 2
  return 3
}

function renderOverview(all:RecordView[], animate=true){
  if(!all.length)return ''
  const openCount=all.filter(c=>c.status==='OPEN').length
  const urgentCount=all.filter(c=>c.urgent).length
  const totalReported=all.reduce((s,c)=>s+(c.stolen||0),0)
  const totalFrozen=all.reduce((s,c)=>s+(c.frozen||0),0)
  const freezePct=totalReported>0?Math.min(100,Math.round((totalFrozen/totalReported)*100)):0
  const fullFrozenCount=all.filter(c=>c.outcome==='RECOVERED').length
  const attention=all.filter(c=>c.status==='OPEN'||c.urgent||c.unsure).slice(0,8)
  const who=user?.bank ? `${user.bank} Desk` : 'Golden Hour Desk'
  const s1=animate?' stagger-1':''
  const s2=animate?' stagger-2':''
  const s3=animate?' stagger-3':''

  return `<article class="overview-wrap">
    <div class="ov-greeting${s1}">
      <small>Live monitoring queue</small>
      <h1>${esc(who)}</h1>
      <p class="hint">Pick a case on the left to review the full record.</p>
    </div>

    <section class="kpi-strip${s2}" aria-label="Queue metrics">
      <div class="kpi-cell">
        <span class="kpi-label">Open Cases</span>
        <strong class="kpi-num">${openCount}</strong>
        <small>${urgentCount} urgent across ${all.length} total</small>
      </div>
      <div class="kpi-cell">
        <span class="kpi-label">Total Frozen</span>
        <strong class="kpi-num green">${amount(totalFrozen)}</strong>
        <small>${freezePct}% of ${amount(totalReported)} reported</small>
      </div>
      <div class="kpi-cell">
        <span class="kpi-label">Frozen in Full</span>
        <strong class="kpi-num">${fullFrozenCount}</strong>
        <small>Closed with full amount held</small>
      </div>
    </section>

    <section class="panel${s3}">
      <div class="panel-head"><h2>Needs Attention</h2><span class="count-tag">${attention.length}</span></div>
      ${attention.length?`<div class="task-list">${attention.map(c=>`<button type="button" class="task-row" data-do="case" value="${esc(c.id)}">
        <div class="task-main"><b>${title(c)}</b><small>${esc(c.id)} · Frozen ${amount(c.frozen)}</small></div>
        <div class="task-pills">${flags(c)}<span class="dot-pill ${statusTone(c.outcome||c.status)}">${words(c.outcome||c.status)}</span></div>
      </button>`).join('')}</div>`:hint('No urgent or open cases right now.')}
    </section>
  </article>`
}

function matchesSearch(c:RecordView, q:string){
  if(!q)return true
  const hay=[c.id,c.run,c.status,c.outcome,...(c.banks||[]),...(c.callers||[]).map(x=>x.name||'')].join(' ').toLowerCase()
  return hay.includes(q)
}

function filteredQueue(){
  const all=[...queue.cases].sort((a,b)=>casePriority(a)-casePriority(b)||Number(b.unsure)-Number(a.unsure))
  const choices=['All','Urgent','Unsure','Theft','Rejected or released','With freezes',...new Set(all.map(c=>c.outcome||c.status))]
  if(!choices.includes(filter))filter='All'
  const q=searchQuery.trim().toLowerCase()
  const rows=all.filter(c=>{
    if(!matchesSearch(c,q))return false
    switch(filter){
      case 'All':return true
      case 'Urgent':return c.urgent
      case 'Unsure':return c.unsure
      case 'Theft':return c.stolen>0||['RECOVERED','LOST','PARTIAL'].includes(c.outcome||'')
      case 'Rejected or released':return ['REJECTED','RELEASED','RELEASE_REFUSED','DUPLICATE'].includes(c.outcome||'')
      case 'With freezes':return c.freezes?.length
      default:return (c.outcome||c.status)===filter
    }
  })
  return {all, choices, rows}
}

function renderCaseItemsHtml(rows:RecordView[], allCount:number){
  return rows.map(c=>`<button data-do="case" value="${esc(c.id)}" class="case ${c.id===selected?'current':''}">
    <div class="case-row-top"><b>${title(c)}</b><span class="case-id">${esc(c.id)}</span></div>
    <span class="status">${flags(c)}<span class="dot-pill ${statusTone(c.outcome||c.status)}">${words(c.outcome||c.status)}</span></span>
    <span class="case-meta">Frozen: ${amount(c.frozen)} · AI ${cost(c.llm_cost_usd)}</span></button>`).join('')||hint(allCount?'No matching cases.':'No cases recorded yet.')
}

function patchQueuePane(animateOverview=false){
  const {all, choices, rows}=filteredQueue()
  const optLabel=(t:string)=>['All','Urgent','Unsure','Theft','Rejected or released','With freezes'].includes(t)?t:label(t)
  const filterEl=document.getElementById('filter') as HTMLSelectElement|null
  if(filterEl){
    filterEl.innerHTML=choices.map(t=>`<option value="${esc(t)}" ${t===filter?'selected':''}>${esc(optLabel(t))}</option>`).join('')
  }
  const summaryEl=document.getElementById('queue-summary')
  if(summaryEl){
    summaryEl.textContent=`${rows.length} of ${all.length} cases${user?.role==='admin'?' · Total AI '+cost(queue.total_cost_usd):''}`
  }
  const listWrap=document.querySelector<HTMLElement>('.list')
  const prevScroll=listWrap?.scrollTop||0
  const itemsEl=document.querySelector<HTMLElement>('.case-items')
  if(itemsEl)itemsEl.innerHTML=renderCaseItemsHtml(rows, all.length)
  if(listWrap)listWrap.scrollTop=prevScroll
  if(!selected){
    const detailEl=document.getElementById('detail')
    if(detailEl)detailEl.innerHTML=renderOverview(rows, animateOverview)
  }
}

async function inbox(id=''){
  const {all, choices, rows}=filteredQueue()
  const changedCase=id!==selected
  selected=id
  if(changedCase){
    showAllSteps=false
    activeCase=null
    lastCaseKey=''
  }
  updateBreadcrumb(id)
  const optLabel=(t:string)=>['All','Urgent','Unsure','Theft','Rejected or released','With freezes'].includes(t)?t:label(t)
  view().innerHTML=`<div class="split ${id?'opened':''}"><section class="list">
    <div class="tools">
      <label class="mob-search" aria-label="Search cases">${ICON_SEARCH}<input type="search" id="mobile-search" placeholder="Search cases…" value="${esc(searchQuery)}"></label>
      <label>Filter cases<select id="filter">${choices.map(t=>`<option value="${esc(t)}" ${t===filter?'selected':''}>${esc(optLabel(t))}</option>`).join('')}</select></label>
      <small id="queue-summary">${rows.length} of ${all.length} cases${user?.role==='admin'?' · Total AI '+cost(queue.total_cost_usd):''}</small>
    </div>
    <div class="case-items">${renderCaseItemsHtml(rows, all.length)}</div></section>
    <div id="detail">${id?button('back','Back to cases','','back')+hint('Loading case…'):renderOverview(rows, true)}</div></div>`
  if(id){
    const c=await api<RecordView>(url(id))
    activeCase=c
    lastCaseKey=JSON.stringify(c)
    updateBreadcrumb(c.id)
    document.getElementById('detail')!.innerHTML=button('back','Back to cases','','back')+detail(c,false)
  }
}

function summarySentence(c:RecordView){
  const destBanks=[...new Set((c.money||[]).map(m=>m.to_bank).filter(b=>b && b!=='CASH') as string[])]
  const srcBank=c.money?.[0]?.from_bank || c.banks?.[0]
  const otherDests=destBanks.filter(b=>b!==srcBank)
  let happened=''
  if(c.stolen>0){
    if(otherDests.length===1) happened=`${amount(c.stolen)} went to an account at ${otherDests[0]}.`
    else if(otherDests.length>1) happened=`${amount(c.stolen)} moved from ${srcBank||'the caller'} to ${otherDests.join(' and ')}.`
    else if(srcBank) happened=`${amount(c.stolen)} moved inside ${srcBank}.`
    else happened=`${amount(c.stolen)} was reported.`
  }else if(c.money?.length){
    const leg=c.money[0]
    happened=`${amount(leg.amount)} was transferred ${leg.from_bank&&leg.to_bank&&leg.from_bank!==leg.to_bank?`from ${leg.from_bank} to ${leg.to_bank}`:`within ${leg.from_bank||leg.to_bank||c.banks?.[0]||'the bank'}`}.`
  }else{
    happened=`Report logged for ${c.banks?.join(', ')||'this case'}.`
  }

  const heldFreezes=(c.freezes||[]).filter(f=>f.status==='ACTIVE'||f.status==='UNDER_REVIEW')
  const frozenBanks=[...new Set(heldFreezes.map(f=>f.bank).filter(Boolean))]
  const atBanks=frozenBanks.length?' at '+frozenBanks.join(', '):''
  let where=''
  if(c.outcome==='RECOVERED'){
    where=`The full ${amount(c.stolen||c.frozen)} is frozen.`
  }else if(c.frozen>0 && c.cash_out>0){
    where=`${amount(c.frozen)} is frozen${atBanks}; ${amount(c.cash_out)} was cashed out.`
  }else if(c.frozen>0){
    where=`${amount(c.frozen)} is held${atBanks}.`
  }else if(c.cash_out>0){
    where=`Nothing is frozen now; ${amount(c.cash_out)} was cashed out.`
  }else{
    where='Nothing is frozen now.'
  }

  const closed=c.status==='CLOSED'||c.status==='RUN_ENDED'
  let next=''
  if(closed) next='The case is closed.'
  else if(c.unsure) next='Waiting for confirmation before updating the hold.'
  else if(c.frozen>0) next='Review the active hold.'
  else next='The case is open for review.'

  return `${happened} ${where} ${next}`
}

function renderEvidenceLinks(ids:string[]|undefined, evidenceIndex:Map<string,number>){
  if(!ids?.length)return ''
  return ids.map(id=>{
    const idx=evidenceIndex.get(id)
    return idx!=null ? `<button type="button" class="ref-chip" data-do="source" value="${idx}">${ICON_DOC}<span>${esc(id)}</span></button>` : `<span class="ref-chip static">${esc(id)}</span>`
  }).join('')
}

function renderConversation(c:RecordView, evidenceIndex:Map<string,number>){
  const callers=c.callers||[]
  const talk=c.talk||[]
  const callerByBank=(bank?:string)=>callers.find(x=>x.bank===bank)

  let bodyHtml=''
  let count=0
  if(talk.length){
    const lastUsIdx=[...talk].map((t,i)=>t.from==='US'?i:-1).filter(i=>i>=0).at(-1)
    const extraCallers=callers.filter(a=>a.message?.trim() && !talk.some(t=>t.from==='CALLER'&&t.text===a.message))
    count=talk.length+extraCallers.length
    const extraHtml=extraCallers.map(a=>`<div class="feed-row">
      <span class="feed-av caller">${esc(initials(a.name||a.bank||'C'))}</span>
      <div class="feed-content">
        <div class="feed-head">
          <span><b>${esc(a.name||'Customer')}</b>${a.bank?` <span class="feed-bank">${esc(a.bank)}</span>`:''} <span class="inline-tag claim">Customer claim</span></span>
          <time>${esc(shortTime(a.at))}</time>
        </div>
        <div class="feed-msg caller"><p class="copy"${a.language?` lang="${esc(a.language)}"`:''}>${esc(a.message)}</p></div>
      </div>
    </div>`).join('')

    const turnsHtml=talk.map((t,i)=>{
      const isCaller=t.from==='CALLER'
      const caller=isCaller?callerByBank(t.bank):undefined
      const whoName=isCaller?(caller?.name||'Customer'):(t.bank||'Desk')
      const subRole=isCaller?(t.bank||''):(i===lastUsIdx?'Final reply':(t.text.includes('?')?'Question':'Reply'))
      const tag=isCaller?'<span class="inline-tag claim">Customer claim</span>':'<span class="inline-tag reply">Our reply</span>'
      const ev=renderEvidenceLinks(t.evidence, evidenceIndex)
      const avText=isCaller?initials(caller?.name||t.bank||'C'):initials(t.bank||'GH')
      return `<div class="feed-row">
        <span class="feed-av ${isCaller?'caller':'reply'}">${esc(avText)}</span>
        <div class="feed-content">
          <div class="feed-head">
            <span><b>${esc(whoName)}</b>${subRole?` <span class="feed-bank">${esc(subRole)}</span>`:''} ${tag}</span>
            <time>${esc(shortTime(t.at))}</time>
          </div>
          <div class="feed-msg ${isCaller?'caller':'reply'}"><p class="copy"${caller?.language?` lang="${esc(caller.language)}"`:''}>${esc(t.text)}</p></div>
          ${ev?`<div class="chip-row">${ev}</div>`:''}
        </div>
      </div>`
    }).join('')
    bodyHtml=`<div class="feed">${extraHtml}${turnsHtml}</div>`
  }else{
    const messages=callers.filter(a=>a.message?.trim())
    count=messages.length
    if(messages.length){
      bodyHtml=`<div class="feed">${messages.map(a=>`<div class="feed-row">
        <span class="feed-av caller">${esc(initials(a.name||a.bank||'C'))}</span>
        <div class="feed-content">
          <div class="feed-head">
            <span><b>${esc(a.name||'Customer')}</b>${a.bank?` <span class="feed-bank">${esc(a.bank)}</span>`:''} <span class="inline-tag claim">Customer claim</span></span>
            <time>${esc(shortTime(a.at))}</time>
          </div>
          <div class="feed-msg caller"><p class="copy"${a.language?` lang="${esc(a.language)}"`:''}>${esc(a.message)}</p></div>
        </div>
      </div>`).join('')}</div>`
    }else{
      const otherBank=user?.bank && !callers.length
      bodyHtml=hint(otherBank?'Customer messages are only visible to the caller’s bank.':'No conversation recorded yet.')
    }
  }

  return `<section class="case-sec" id="sec-conversation" tabindex="-1">
    <div class="sec-bar"><h2>Conversation</h2>${count?`<span class="count-tag">${count}</span>`:''}</div>
    ${bodyHtml}
  </section>`
}

type VisualNode = {
  key:string, bank:string, account?:string, role:string,
  why:string[], evidence:string[], frozen:number, freezeLabel?:string, freezeTone?:'green'|'amber', redacted:boolean
}

function matchAccount(accounts:AccountNode[], bank?:string, rawLabel?:string, isOrigin=false){
  if(!bank)return undefined
  if(rawLabel){
    const exact=accounts.find(a=>a.bank===bank && a.account && rawLabel.startsWith(a.account))
    if(exact)return exact
  }
  const bankAccts=accounts.filter(a=>a.bank===bank)
  if(bankAccts.length===1)return bankAccts[0]
  if(!rawLabel && isOrigin)return bankAccts.find(a=>a.role==='CALLER')
  return undefined
}

function buildVisualNode(c:RecordView, bank:string|undefined, rawLabel:string|undefined, isOrigin:boolean, cashRef?:string): VisualNode {
  if(rawLabel==='CASH'){
    return {
      key:'CASH', bank:'Cash', role:'CASH',
      why:['Withdrawn as cash'], evidence:cashRef?[cashRef]:[], frozen:0, redacted:false
    }
  }
  const accounts=c.accounts||[]
  const acct=matchAccount(accounts, bank, rawLabel, isOrigin)
  const effectiveBank=acct?.bank || bank || 'Bank'
  const effectiveAccount=acct?.account || (rawLabel && rawLabel!=='CASH' ? rawLabel : undefined)
  const redacted=Boolean(user?.bank && effectiveBank!==user.bank && !effectiveAccount)
  const ambiguousRemote=redacted && accounts.filter(a=>a.bank===effectiveBank).length>1

  const matchingFreezes=ambiguousRemote ? [] : (c.freezes||[]).filter(f=>{
    if(f.bank!==effectiveBank)return false
    if(effectiveAccount && f.account)return effectiveAccount.startsWith(f.account) || f.account.startsWith(effectiveAccount)
    return true
  })
  const activeSum=matchingFreezes.filter(f=>f.status==='ACTIVE'||f.status==='RELEASED_TO_VICTIM').reduce((s,f)=>s+f.amount,0)
  const reviewSum=matchingFreezes.filter(f=>f.status==='UNDER_REVIEW').reduce((s,f)=>s+f.amount,0)
  const frozenAmt=(activeSum+reviewSum) || (acct?.frozen || 0)
  const freezeTone=reviewSum>0 && activeSum===0 ? 'amber' : 'green'
  const freezeLabel=frozenAmt>0
    ? `${reviewSum>0 && activeSum===0 ? 'Under review' : 'Frozen'} · ${amount(frozenAmt)}`
    : undefined

  const role=acct?.role || (isOrigin && (c.callers||[]).some(x=>!x.bank||x.bank===effectiveBank) ? 'CALLER' : 'UNSURE')
  const why=acct?.why?.length ? acct.why : []
  const evidence=acct?.evidence?.length ? acct.evidence : []

  return {
    key:`${effectiveBank}|${effectiveAccount||'private'}`,
    bank:effectiveBank,
    account:effectiveAccount,
    role,
    why,
    evidence,
    frozen:frozenAmt,
    freezeLabel,
    freezeTone,
    redacted
  }
}

function renderAccountRow(node:VisualNode, evidenceIndex:Map<string,number>){
  const rm=roleInfo(node.role)
  const ev=renderEvidenceLinks(node.evidence, evidenceIndex)
  const whyHtml=node.why.length
    ? `<p class="ledger-why">${esc(node.why.join(' · '))}</p>`
    : node.redacted
      ? `<p class="ledger-why muted">Other bank details hidden.</p>`
      : ''
  const pillTone=node.role==='SUSPECTED'?'red':node.role==='ORDINARY'?'green':node.role==='UNSURE'?'amber':node.role==='CALLER'?'blue':node.role==='PASSED'?'purple':'neutral'
  return `<div class="ledger-acct">
    <div class="ledger-acct-top">
      <div class="ledger-id">
        <span class="mono-sq ${node.role==='CASH'?'muted-sq':''}">${esc(node.bank.slice(0,2).toUpperCase())}</span>
        <div>
          <div class="ledger-title-line"><b>${esc(node.bank)}</b>${node.account?`<span class="ledger-num">${esc(node.account)}</span>`:(node.role!=='CASH'?'<span class="ledger-num muted">Private</span>':'')}</div>
          <span class="dot-pill ${pillTone}">${esc(rm.label)}</span>
        </div>
      </div>
      ${node.freezeLabel?`<span class="freeze-pill ${node.freezeTone==='amber'?'amber':''}">${esc(node.freezeLabel)}</span>`:''}
    </div>
    ${whyHtml}
    ${ev?`<div class="chip-row">${ev}</div>`:''}
  </div>`
}

function renderTransferStrip(leg:MoneyLeg, index:number){
  return `<div class="ledger-hop" id="source-${index}" tabindex="-1">
    <span class="hop-icon" aria-hidden="true">${ICON_ARROW_DOWN}</span>
    <span class="hop-label">${leg.to==='CASH'?'Cashed out':'Transferred'}</span>
    <b class="hop-amt">${amount(leg.amount)}</b>
    <span class="hop-time">${esc(shortTime(leg.at))}</span>
    ${leg.ref?`<span class="hop-ref">${esc(leg.ref)}</span>`:''}
  </div>`
}

function renderMoneyMap(c:RecordView, evidenceIndex:Map<string,number>){
  const remote=user?.bank?c.banks?.filter(b=>b!==user?.bank):[]
  const money=c.money||[]

  let flowHtml=''
  if(money.length){
    const endpoints=money.map((m,i)=>({
      from:buildVisualNode(c, m.from_bank, m.from, i===0),
      to:buildVisualNode(c, m.to_bank, m.to, false, m.ref),
      leg:m,
      index:i
    }))
    const isChain=endpoints.every((e,i)=>i===0 || e.from.key===endpoints[i-1].to.key)
    if(isChain){
      const parts:string[]=[renderAccountRow(endpoints[0].from, evidenceIndex)]
      for(const e of endpoints){
        parts.push(renderTransferStrip(e.leg, e.index))
        parts.push(renderAccountRow(e.to, evidenceIndex))
      }
      flowHtml=`<div class="ledger-box">${parts.join('')}</div>`
    }else{
      flowHtml=endpoints.map(e=>`<div class="ledger-box">${renderAccountRow(e.from, evidenceIndex)}${renderTransferStrip(e.leg, e.index)}${renderAccountRow(e.to, evidenceIndex)}</div>`).join('')
    }
  }else if(c.accounts?.length){
    const nodes=c.accounts.map(a=>buildVisualNode(c, a.bank, a.account, a.role==='CALLER'))
    flowHtml=`<div class="ledger-box">${nodes.map(n=>renderAccountRow(n, evidenceIndex)).join('')}</div>`
  }else{
    flowHtml=hint('No transfers recorded.')
  }

  const freezesHtml=c.freezes?.length
    ? `<div class="panel table-panel">${c.freezes.map((f,i)=>`<div class="freeze-line" id="source-${money.length+i}" tabindex="-1">
        <div class="row-left">
          <span class="mono-sq green-sq">${esc(f.bank.slice(0,2))}</span>
          <div>
            <b>${esc(f.bank)}${f.account?' · '+esc(f.account):''}</b>
            <small>${esc([shortTime(f.at),f.id,f.basis].filter(Boolean).join(' · '))}</small>
          </div>
        </div>
        <div class="row-right">
          <span class="dot-pill ${statusTone(f.status)}">${words(f.status)}</span>
          ${f.kind?`<span class="mono-tag">${words(f.kind)}</span>`:''}
          <b class="freeze-num">${amount(f.amount)}</b>
        </div>
      </div>`).join('')}</div>`
    : hint('No freezes recorded.')

  return `<section class="case-sec" id="sec-money" tabindex="-1">
    <div class="sec-bar"><h2>Money map</h2>${remote?.length?`<span class="count-tag">Other banks limited</span>`:''}</div>
    ${remote?.length?hint('Other banks ('+esc(remote.join(', '))+'): details hidden.'):''}
    ${flowHtml}
    <h3 id="freezes" tabindex="-1" class="sub-label">Freezes</h3>
    ${freezesHtml}
  </section>`
}

function isKeyDecision(s:Step){
  if(s.unsure || isCorrectionStep(s))return true
  const kind=String(s.kind||'').toUpperCase()
  const res=String(s.result||'').toUpperCase()
  if(['PENDING','QUEUED','WATCHING','UNVERIFIED'].includes(res))return false
  if(['REPLY','ACK','ACCEPTED','LOG','NOTIFY','PING','QUEUED','RECEIVED','READ'].includes(kind))return false
  if(kind==='GUARD')return res==='HELD'||res==='REJECTED'||res==='FAILED'
  if(['FREEZE','REQUEST_FREEZE','CONFIRM_FREEZE','RELEASE_FREEZE','ESCALATE','DECISION','JUDGE','JUDGMENT','CONFIRM','RELEASE','REFUSE','CLOSE','INTAKE','OUTCOME','RECOVERY','HOLD_REVIEW','RULE_CHANGE'].includes(kind))return true
  if(['FROZEN','CONFIRMED','RELEASED','RELEASE_REFUSED','REFUSED','NO_FREEZE','REJECTED','CLOSED','RECOVERED','FAILED','ERROR','WAITING','UNSURE','PARTIAL','LOST','DENIED','DECLINED','APPROVED','VERIFIED','HELD','DUPLICATE','CAUTION'].includes(res))return true
  return false
}

function renderStepItem(s:Step, evidenceIndex:Map<string,number>){
  const ev=renderEvidenceLinks(s.evidence, evidenceIndex)
  const caution=isCorrectionStep(s)
  return `<li class="step-item${caution?' caution':''}">
    <div class="step-top">
      <span class="step-meta">${esc(shortTime(s.at))}${s.bank?' · '+esc(s.bank):''} · ${words(s.kind)}</span>
      <span class="step-num">Step ${esc(s.n)}${s.repeat_count&&s.repeat_count>1?` · ×${s.repeat_count}`:''}</span>
    </div>
    <h3>${esc(s.title)} <span class="dot-pill ${statusTone(s.result)}">${words(s.result)}</span></h3>
    <p class="copy">${esc(s.reason)}</p>
    ${s.unsure?`<p class="unsure-note">Unsure${typeof s.unsure==='string'?': '+esc(s.unsure):''}</p>`:''}
    ${s.documents?.length||ev?`<div class="step-links">
      ${s.documents?.length?`<div class="chip-group"><span class="chip-lbl">Rule</span>${s.documents.map(d=>`<button type="button" class="ref-chip rule" data-do="document" value="${esc(d)}">${ICON_DOC}<span>${esc(d)}</span></button>`).join('')}</div>`:''}
      ${ev?`<div class="chip-group"><span class="chip-lbl">Evidence</span>${ev}</div>`:''}
    </div>`:''}
    ${s.model||s.cost_usd!=null?`<small class="step-cost">${esc(s.model||'')}${s.cost_usd!=null?' · '+cost(s.cost_usd):''}</small>`:''}
  </li>`
}

function renderDecisions(c:RecordView, evidenceIndex:Map<string,number>){
  const steps=c.steps||[]
  if(!steps.length)return `<section class="case-sec" id="sec-decisions"><div class="sec-bar"><h2 id="timeline" tabindex="-1">Decisions</h2></div>${hint('No steps visible yet.')}</section>`
  const keySteps=steps.filter(isKeyDecision)
  const hasRoutine=keySteps.length>0 && keySteps.length<steps.length
  const shown=(!hasRoutine || showAllSteps) ? steps : keySteps
  const countLabel=showAllSteps || !hasRoutine ? `${shown.length} total` : `${shown.length} key`
  const toggleBtn=hasRoutine
    ? button('toggle-steps', showAllSteps?`Show key decisions (${keySteps.length})`:`Show all steps (${steps.length})`, '', 'soft-btn steps-toggle')
    : ''
  return `<section class="case-sec" id="sec-decisions">
    <div class="sec-bar">
      <div class="sec-bar-left"><h2 id="timeline" tabindex="-1">Decisions</h2><span class="count-tag">${esc(countLabel)}</span></div>
      ${toggleBtn}
    </div>
    <ol class="timeline">${shown.map(s=>renderStepItem(s, evidenceIndex)).join('')}</ol>
  </section>`
}

function buildEvidenceIndex(c:RecordView){
  const evidenceIndex=new Map<string,number>()
  ;(c.money||[]).forEach((m,i)=>{if(m.ref)evidenceIndex.set(m.ref,i)})
  ;(c.freezes||[]).forEach((f,i)=>{if(f.id)evidenceIndex.set(f.id,(c.money?.length||0)+i)})
  return evidenceIndex
}

function detail(c:RecordView, silent=false){
  const steps=c.steps||[]
  const evidenceIndex=buildEvidenceIndex(c)
  const dateStr=extractDate(c)
  const statusText=c.outcome?label(c.outcome):label(c.status)
  const freezePct=c.stolen>0?Math.min(100,Math.round((c.frozen/c.stolen)*100)):0
  const monoCode=(c.money?.[0]?.from_bank||c.banks?.[0]||c.id).slice(0,2).toUpperCase()
  const appliedStep=steps.find(isCorrectionStep)

  return `<article class="case-shell${silent?' no-anim':''}">
    <div class="case-header">
      <div class="case-header-main">
        <span class="mono-sq lg">${esc(monoCode)}</span>
        <div class="case-title-block">
          <h1>${title(c)}</h1>
          <div class="status">
            ${flags(c)}
            <span class="dot-pill ${statusTone(c.outcome||c.status)}">${esc(statusText)}</span>
            ${c.outcome&&c.status?`<span class="mono-tag">${words(c.status)}</span>`:''}
          </div>
        </div>
      </div>
      <div class="header-meter">
        <span class="meter-lbl">Frozen</span>
        <div class="mini-bar"><i style="width:${freezePct}%"></i></div>
        <span class="meter-pct">${freezePct}%</span>
      </div>
    </div>

    <div class="case-tabs" role="navigation" aria-label="Case sections">
      <button type="button" class="tab-link active" data-do="sec-conversation">Conversation</button>
      <button type="button" class="tab-link" data-do="sec-money">Money map</button>
      <button type="button" class="tab-link" data-do="freezes">Check freezes</button>
      <button type="button" class="tab-link" data-do="timeline">Review decisions</button>
      <button type="button" class="tab-link" data-do="sec-correct">Correct</button>
    </div>

    <div class="case-grid">
      <div class="case-main">
        <p class="summary-strip">${esc(summarySentence(c))}</p>
        ${appliedStep?`<div class="correction-banner" role="note">
          <span class="dot-pill amber">Prior correction applied</span>
          <p>${esc(appliedStep.reason)}</p>
        </div>`:''}
        ${renderConversation(c, evidenceIndex)}
        ${renderMoneyMap(c, evidenceIndex)}
        ${renderDecisions(c, evidenceIndex)}

        <section class="case-sec" id="sec-correct" tabindex="-1">
          <div class="sec-bar"><h2>Correct a decision</h2></div>
          ${c.corrections?.map(x=>`<p class="copy correction-note"><b>${esc(x.bank)}</b> · ${esc(x.reason)}</p>`).join('')||hint('No corrections recorded.')}
          ${user?.role==='bank'&&steps.length?`<form id="correction"><label>Wrong decision<select name="step" required>${steps.map(s=>`<option value="${esc(s.n)}">${esc(s.n)} · ${esc(s.title||s.kind)}</option>`).join('')}</select></label>
            <label>Why was it wrong?<textarea required name="reason" placeholder="Explain what the system missed…"></textarea></label><div class="form-actions"><button class="primary">Record correction</button></div></form>`:''}
        </section>
      </div>

      <aside class="case-props" aria-label="Case properties">
        <div class="prop-group">
          <div class="prop-heading">Properties</div>
          <dl class="prop-dl">
            <div><dt>Case ID</dt><dd class="mono">${esc(c.id)}</dd></div>
            <div><dt>Run</dt><dd class="mono">${esc(c.run)}</dd></div>
            ${dateStr?`<div><dt>Date</dt><dd>${esc(dateStr)}</dd></div>`:''}
            <div><dt>Status</dt><dd>${words(c.status)}</dd></div>
            <div><dt>${user?.role==='bank'?'Bank AI':'Total AI'}</dt><dd class="mono">${cost(c.llm_cost_usd)}</dd></div>
          </dl>
        </div>

        <div class="prop-group">
          <div class="prop-heading">Financials</div>
          <dl class="prop-dl">
            <div><dt>Reported</dt><dd class="mono">${amount(c.stolen)}</dd></div>
            <div><dt>Frozen</dt><dd class="mono green">${amount(c.frozen)}</dd></div>
            <div><dt>Cashed out</dt><dd class="mono ${c.cash_out>0?'red':''}">${amount(c.cash_out)}</dd></div>
          </dl>
        </div>

        ${c.banks?.length?`<div class="prop-group">
          <div class="prop-heading">Banks</div>
          <div class="bank-chips">${c.banks.map(b=>`<span class="bank-chip"><span class="mono-sq xs">${esc(b.slice(0,2))}</span>${esc(b)}</span>`).join('')}</div>
        </div>`:''}

        ${c.linked?.length?`<div class="prop-group">
          <div class="prop-heading">Linked cases</div>
          <div class="chip-row">${c.linked.map(id=>button('case',id,id,'ref-chip')).join('')}</div>
        </div>`:''}
      </aside>
    </div>
  </article>`
}

async function session(){
  user=await api<Session>('/me')
  await load()
}
async function action(work:()=>Promise<void>,initial=false){
  if(busy)return
  busy=true
  main.inert=true
  main.setAttribute('aria-busy','true')
  const error=main.querySelector('[role=alert]')
  if(error)error.textContent=''
  try{await work()}
  catch(e){
    const status=e instanceof Failure?e.status:0
    const hadSession=!!user
    if(!main.querySelector('[role=alert]')||status===403||(status===401&&user))signIn()
    else if(view()?.firstElementChild?.classList.contains('hint'))view().innerHTML=hint('Refresh to try again.')
    else if(status===404&&selected){selected='';activeCase=null;await inbox()}
    if(status===401&&initial)return
    alertText(status===401?(hadSession?'Your session ended. Sign in again.':'Check your email and password.'):
      e instanceof Failure?e.message:'Could not reach the portal. Check your connection and try again.')
  }finally{
    main.inert=false
    main.removeAttribute('aria-busy')
    busy=false
  }
}

function jumpTo(elId:string){
  const h=document.getElementById(elId)
  if(!h)return
  h.focus()
  h.scrollIntoView({block:'center',behavior:'smooth'})
  h.classList.remove('flash-focus')
  void h.offsetWidth
  h.classList.add('flash-focus')
}

main.onclick=e=>{
  const b=(e.target as Element).closest<HTMLButtonElement>('button[data-do]')
  if(!b)return
  const id=b.value
  const act=b.dataset.do||''
  if(act==='timeline'||act==='freezes'||act==='source'||act.startsWith('sec-')){
    if(b.classList.contains('tab-link')){
      document.querySelectorAll('.tab-link.active').forEach(t=>t.classList.remove('active'))
      b.classList.add('active')
    }
    jumpTo(act==='source'?'source-'+id:act)
    return
  }
  if(act==='toggle-steps'){
    if(!activeCase)return
    showAllSteps=!showAllSteps
    const sec=document.getElementById('sec-decisions')
    if(sec)sec.outerHTML=renderDecisions(activeCase, buildEvidenceIndex(activeCase))
    return
  }
  if(act==='live'){
    livePoll=!livePoll
    b.classList.toggle('on',livePoll)
    b.setAttribute('aria-pressed',String(livePoll))
    b.innerHTML=`<i aria-hidden="true"></i>${livePoll?'Live · 10s':'Live off'}`
    syncPoll()
    return
  }
  void action(async()=>{
    switch(act){
      case 'evfail':{
        await fetchFailuresExtras(false)
        return
      }
      case 'document':{
        const d=(await api<Documents>('/documents')).documents.find(d=>d.id===id)
        const dialog=document.createElement('dialog')
        dialog.innerHTML=`<div class="dlg-head"><div><span class="mono-tag">${esc(d?.issuer||'RULE')}</span><h2>${esc(id)} ${esc(d?.title)}</h2></div><form method="dialog"><button class="soft-btn">Close</button></form></div><p class="copy">${esc(d?.body||'No text available for this reference.')}</p>`
        dialog.onclose=()=>dialog.remove()
        main.append(dialog)
        dialog.showModal()
        return
      }
      case 'signup':return signIn(true)
      case 'login':return signIn()
      case 'logout':await api('/logout','POST');return signIn()
      case 'refresh':return session()
      case 'nav':page=id;selected='';activeCase=null;showAllSteps=false;filter='All';searchQuery='';return load()
      case 'back':return inbox()
      case 'case':
        if(page!=='Cases'){page='Cases';shell()}
        if(!queue.cases.some(c=>c.id===id)||!b.classList.contains('case'))filter='All'
        return inbox(id)
      case 'suspend':
      case 'approve':{
        const suspend=act==='suspend'
        if(suspend&&!confirm('Suspend this bank and sign its officers out?'))return
        await api('/banks/'+encodeURIComponent(id),'PATCH',{status:suspend?'suspended':'approved'})
        return load()
      }
      case 'delete':
        if(!confirm('Remove this notice from customer answers?'))return
        await api('/notices/'+encodeURIComponent(id),'DELETE')
        return load()
    }
  })
}
main.oninput=e=>{
  const input=e.target as HTMLInputElement
  if(input.id==='doc-search'){
    const q=input.value.trim().toLowerCase()
    document.querySelectorAll<HTMLElement>('#doc-list details').forEach(el=>{
      el.hidden=Boolean(q && !el.dataset.doc?.includes(q))
    })
  }else if(input.id==='quick-search'||input.id==='mobile-search'){
    searchQuery=input.value
    const otherId=input.id==='quick-search'?'mobile-search':'quick-search'
    const other=document.getElementById(otherId) as HTMLInputElement|null
    if(other&&other.value!==searchQuery)other.value=searchQuery
    if(page==='Cases')patchQueuePane(false)
  }
}
main.onchange=e=>{
  const s=e.target as HTMLSelectElement
  if(s.id==='filter'){filter=s.value;patchQueuePane(false)}
}
main.onsubmit=e=>{
  if((e.target as HTMLFormElement).method==='dialog')return
  e.preventDefault()
  const form=e.target as HTMLFormElement
  const data=Object.fromEntries(new FormData(form)) as Record<string,string>
  void action(async()=>{
    if(form.id==='login'||form.id==='signup'){
      user=await api<Session>('/'+form.id,'POST',data)
      livePoll=true
    }else if(form.id==='correction'){
      if(!data.reason.trim())return alertText('Enter a reason.')
      await api(url(selected)+'/corrections','POST',{reason:'Step '+data.step+': '+data.reason.trim()})
      return inbox(selected)
    }else{
      if(!data.title.trim()||!data.body.trim())return alertText('Enter both title and answer.')
      const id=form.dataset.id
      await api('/notices'+(id?'/'+encodeURIComponent(id):''),id?'PUT':'POST',data)
    }
    await load()
  })
}
window.addEventListener('keydown',e=>{
  if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='k'){
    const s=(document.getElementById('quick-search')||document.getElementById('mobile-search')) as HTMLInputElement|null
    if(s){e.preventDefault();s.focus();s.select()}
  }
})
window.addEventListener('pageshow',e=>{if(e.persisted)location.reload()})
void action(session,true)

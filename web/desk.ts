import '@fontsource/ibm-plex-sans/400.css'
import '@fontsource/ibm-plex-sans/500.css'
import '@fontsource/ibm-plex-sans/600.css'
import '@fontsource/ibm-plex-sans/700.css'
import '@fontsource/ibm-plex-mono/400.css'
import '@fontsource/ibm-plex-mono/500.css'
import '@fontsource/ibm-plex-mono/600.css'
import './desk.css'

type Session = {role: 'admin'|'bank', bank: string|null, status: string, email: string}
type Bank = Session & {id:number}
type Notice = {id:number,title:string,body:string}
type Documents = {documents:{id:string,title:string,issuer:string,body:string|null}[]}
type EventFailure = {id?:number,at?:string,bank?:string,event_id?:string,kind?:string,error?:string,reason?:string,status?:string}
type Step = {n:number,at:string,kind:string,title:string,result:string,reason:string,documents:string[],evidence:string[],unsure?:string,model?:string,cost_usd?:number,bank?:string}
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
const brand = '<strong class="brand"><svg width="26" height="26" viewBox="0 0 26 26" aria-hidden="true"><rect width="26" height="26" rx="7" fill="#30AFFF"/><path d="M5 17h16M7 14a6 6 0 0 1 12 0M13 5v2" stroke="#062438" stroke-width="2" stroke-linecap="round" fill="none"/></svg>Golden Hour</strong>'

const NAV_ICONS: Record<string,string> = {
  Cases:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 9h10M7 13h6"/></svg>',
  Failures:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z"/><path d="M12 9v4M12 17h.01"/></svg>',
  Banks:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 10h18M5 10v8M9 10v8M15 10v8M19 10v8M2 18h20M12 3 2 8v2h20V8l-10-5Z"/></svg>',
  Notices:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.7 21a2 2 0 0 1-3.4 0"/></svg>',
  Documents:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6M8 13h8M8 17h5"/></svg>',
}
const SEC_ICONS = {
  chat:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>',
  flow:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="6" cy="12" r="3"/><circle cx="18" cy="12" r="3"/><path d="M9 12h6"/></svg>',
  shield:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>',
  edit:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>',
  alert:'<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><path d="M12 8v4M12 16h.01"/></svg>',
}

const esc = (v:unknown) => String(v ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;')
const cost = (n?:number) => Number.isFinite(n) ? '$'+Number(n).toLocaleString('en-US',{minimumFractionDigits:2,maximumFractionDigits:8}) : 'Not reported'
const amount = (n:unknown) => typeof n==='number' && Number.isFinite(n) ? 'BDT '+n.toLocaleString('en-IN') : 'Not reported'

const STATUS_LABELS: Record<string,string> = {
  OPEN:'Open', CLOSED:'Closed', RUN_ENDED:'Closed', LOST:'Lost', RECOVERED:'Recovered',
  PARTIAL:'Partially frozen', REJECTED:'Refused', RELEASED:'Released',
  RELEASED_TO_VICTIM:'Returned to caller', ACTIVE:'Held', WAITING:'Waiting',
  CONFIRMED:'Confirmed', FROZEN:'Frozen', FAILED:'Failed', CLEAR:'Clear',
  NO_FREEZE:'Refused', SENT:'Sent', UNSURE:'Unsure', FULL:'Full freeze', TEMPORARY:'Temporary hold'
}
function label(v?:string|null){
  if(!v)return ''
  const key=String(v).toUpperCase()
  if(STATUS_LABELS[key])return STATUS_LABELS[key]
  const clean=String(v).replaceAll('_',' ').toLowerCase()
  return clean.charAt(0).toUpperCase()+clean.slice(1)
}
const words = (v:unknown) => esc(label(v==null?'':String(v)))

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

let user:Session|null=null, page='Cases', filter='All', selected='', queue:Queue={cases:[],total_cost_usd:0}
let busy=false, livePoll=false, pollTimer:number|undefined

function stopPoll(){
  if(pollTimer!==undefined){clearInterval(pollTimer);pollTimer=undefined}
}
function syncPoll(){
  stopPoll()
  if(!livePoll||user?.status!=='approved')return
  pollTimer=window.setInterval(()=>{
    if(busy||document.hidden||document.querySelector('dialog[open]'))return
    const tag=document.activeElement?.tagName
    if(tag==='INPUT'||tag==='TEXTAREA'||tag==='SELECT')return
    if(page==='Cases'||page==='Failures')void action(()=>load())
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
  livePoll=false
  user=null
  selected=''
  filter='All'
  page='Cases'
  queue={cases:[],total_cost_usd:0}
  main.innerHTML=`<div class="entry"><section class="card entry-card">${brand}
    <h1>${join?'Request bank access':'Sign in'}</h1>
    ${hint(join?'An administrator must approve your request.':'Use your bank or administrator account.')}
    <form id="${join?'signup':'login'}">
    ${join?'<label>Bank<select name="bank" required><option value="">Select a bank</option><option value="BCB">Byte City Bank</option><option value="DOEL">Doel Wallet</option><option value="NEON">Neon Bank</option><option value="OHB">Old Harbour Bank</option><option value="SKY">Skyline Bank</option></select></label>':''}
    <label>Email<input type="email" name="email" autocomplete="username" required></label>
    <label>Password<input type="password" name="password" autocomplete="${join?'new':'current'}-password" required></label>
    ${join?hint('Password length: 12 to 128 bytes.'):''}
    <div role="alert"></div><button class="primary">${join?'Request approval':'Sign in'}</button>
    </form>${button(join?'login':'signup',join?'Back to sign in':'Request bank access','','link')}
    </section></div>`
}
function shell(){
  const u=user!
  const tabs=u.role==='admin'?['Cases','Failures','Banks','Documents']:['Cases','Notices','Documents']
  const active=u.status==='approved'
  const openCount=queue.cases.filter(c=>c.status==='OPEN').length
  const navBtn=(t:string)=>`<button type="button" class="${t===page?'current':''}" data-do="nav" value="${esc(t)}" aria-label="${esc(t)}">${NAV_ICONS[t]||''}<span class="nav-text">${esc(t)}</span>${t==='Cases'&&openCount?`<span class="nav-badge" aria-hidden="true">${openCount}</span>`:''}</button>`
  const crumb=active?(selected?`Desk › ${page} › ${selected}`:`Desk › ${page}`):'Desk › Bank access'
  main.innerHTML=`<div class="desk"><aside>
    <div class="aside-top">${brand}<span class="role-tag">${esc(u.bank||'Admin')}</span></div>
    <div class="nav-label">Navigation</div>
    <nav>${active?tabs.map(navBtn).join(''):''}</nav>
    <footer>
      <div class="user-card">
        <span class="avatar">${esc(initials(u.bank||u.email))}</span>
        <div class="user-meta"><b>${esc(u.bank||'Administrator')}</b><small>${esc(u.email)}</small></div>
      </div>
      ${button('logout','Sign out','','ghost-btn')}
    </footer></aside>
   <div class="surface">
     <header>
       <div class="head-title"><span class="crumb">${esc(crumb)}</span><b>${active?page:'Bank access'}</b></div>
       <div class="head-actions">
         ${active&&(page==='Cases'||page==='Failures')?`<button type="button" class="live-btn ${livePoll?'on':''}" data-do="live" aria-pressed="${livePoll}"><i aria-hidden="true"></i>${livePoll?'Live · 10s':'Live off'}</button>`:''}
         ${button('refresh',active?'Refresh':'Check status','','soft-btn')}
       </div>
     </header>
     <div role="alert"></div>
     <div id="view">${active?hint('Loading records…'):`<article><div class="card"><h1>${u.status==='pending'?'Waiting for approval':'Access suspended'}</h1>${hint('Only an administrator can approve bank access.')}</div></article>`}</div>
   </div></div>`
}
const view=()=>document.getElementById('view')!

function updateNavBadge(){
  const openCount=queue.cases.filter(c=>c.status==='OPEN').length
  const btn=document.querySelector('nav button[value="Cases"]')
  if(!btn)return
  const existing=btn.querySelector('.nav-badge')
  if(openCount){
    if(existing)existing.textContent=String(openCount)
    else btn.insertAdjacentHTML('beforeend',`<span class="nav-badge">${openCount}</span>`)
  }else if(existing)existing.remove()
}

async function load(){
  shell()
  if(user?.status!=='approved')return
  if(page==='Banks'){
    const {banks}=await api<{banks:Bank[]}>('/banks')
    banks.sort((a,b)=>Number(b.status==='pending')-Number(a.status==='pending'))
    view().innerHTML=`<article><div class="card"><h1>Bank access</h1>${hint('Suspending access signs officers out. Case handling continues.')}
    ${banks.map(b=>`<section class="row"><div><b>${esc(b.bank)}</b> · <span class="pill subtle">${esc(label(b.status))}</span><br><small>${esc(b.email)}</small></div>
      ${b.status==='approved'?button('suspend','Suspend',b.id):button('approve','Approve',b.id,'primary')}</section>`).join('')||hint('No banks have requested access.')}</div></article>`
  }else if(page==='Documents'){
    const {documents}=await api<Documents>('/documents')
    view().innerHTML=`<article><div class="card"><h1>Bank documents</h1>${hint('Read only. Issued by the banks and the city.')}
      ${documents.length>3?'<input type="search" id="doc-search" class="doc-search" aria-label="Filter documents" placeholder="Filter by bank, ID, or title…">':''}
      <div id="doc-list">${documents.map(d=>`<details data-doc="${esc((d.issuer+' '+d.id+' '+d.title).toLowerCase())}"><summary><span class="pill subtle">${esc(d.issuer)}</span> <b>${esc(d.id)}</b> · ${esc(d.title)}</summary><p class="copy">${esc(d.body||'Only the document details are available.')}</p></details>`).join('')||hint('No documents available.')}</div></div></article>`
  }else if(page==='Notices'){
    const {notices}=await api<{notices:Notice[]}>('/notices')
    view().innerHTML=`<article><div class="card"><h1>Bank notices</h1>${hint('These answers help customers. They cannot authorize a freeze.')}
      <details><summary>Add notice</summary>${noticeForm()}</details>
      ${notices.map(n=>`<details><summary>${esc(n.title)}</summary>${noticeForm(n)}</details>`).join('')||hint('No notices published.')}</div></article>`
  }else{
    queue=await api<Queue>('/cases')
    updateNavBadge()
    if(page==='Failures'){
      const stepRows=queue.failures?.map(f=>`<section class="row"><div><b>${esc(f.kind)}</b> · <span class="pill urgent">${esc(label(f.result))}</span><br><small>${esc([f.bank,shortTime(f.at)].filter(Boolean).join(' · '))}</small></div>${f.case_id?button('case',f.case_id,f.case_id,'soft-btn'):''}</section>`).join('')||hint('No failures recorded.')
      view().innerHTML=`<article class="case-article">
        <div class="card section-card"><h1>Failed actions</h1>${hint('Failed or rejected case actions.')}${stepRows}</div>
        <div class="card section-card"><div class="top-meta"><h2>Event delivery failures</h2>${button('evfail','Check event failures','','soft-btn')}</div><div id="ev-fail-list">${hint('Incoming city events that failed.')}</div></div>
      </article>`
    }else await inbox(selected)
  }
}
function noticeForm(n?:Notice){
  return `<form data-id="${esc(n?.id)}" class="notice"><label>Title<input required name="title" value="${esc(n?.title)}"></label>
   <label>Answer<textarea required name="body">${esc(n?.body)}</textarea></label>
   <div><button class="primary">${n?'Save changes':'Publish notice'}</button> ${n?button('delete','Remove',n.id):''}</div></form>`
}
function flags(c:RecordView){
  return (c.urgent?'<span class="pill urgent">Urgent</span>':'')+(c.unsure?'<span class="pill unsure">Unsure</span>':'')
}
function casePriority(c:RecordView){
  const isOpen=c.status==='OPEN'
  if(isOpen&&c.urgent)return 0
  if(isOpen)return 1
  if(c.urgent)return 2
  return 3
}

function renderOverview(all:RecordView[]){
  if(!all.length)return ''
  const openCount=all.filter(c=>c.status==='OPEN').length
  const urgentCount=all.filter(c=>c.urgent).length
  const totalStolen=all.reduce((s,c)=>s+(c.stolen||0),0)
  const totalFrozen=all.reduce((s,c)=>s+(c.frozen||0),0)
  const freezePct=totalStolen>0?Math.min(100,Math.round((totalFrozen/totalStolen)*100)):0
  const recoveredCount=all.filter(c=>c.outcome==='RECOVERED').length
  const attention=all.filter(c=>c.status==='OPEN'||c.urgent||c.unsure).slice(0,5)
  return `<article class="case-article">
    <div class="overview-head">
      <small>Live monitoring queue</small>
      <h1>Case desk overview</h1>
      <p class="hint">Pick a case on the left to review the full record.</p>
    </div>
    <div class="kpi-grid">
      <div class="kpi-card">
        <div class="kpi-top"><span>Open cases</span><span class="kpi-badge amber">${urgentCount} urgent</span></div>
        <div class="kpi-val">${openCount}</div>
        <small>${all.length} total in queue</small>
        <div class="bar"><i style="width:${all.length?Math.round((openCount/all.length)*100):0}%"></i></div>
      </div>
      <div class="kpi-card hero">
        <div class="kpi-top"><span>Total frozen</span><span class="kpi-badge hero-pill">${freezePct}% held</span></div>
        <div class="kpi-val">${amount(totalFrozen)}</div>
        <small>Of ${amount(totalStolen)} stolen</small>
        <div class="bar"><i style="width:${freezePct}%"></i></div>
      </div>
      <div class="kpi-card">
        <div class="kpi-top"><span>Recovered</span><span class="kpi-badge teal">${recoveredCount} closed</span></div>
        <div class="kpi-val">${recoveredCount}</div>
        <small>Returned to callers</small>
        <div class="bar"><i style="width:${all.length?Math.round((recoveredCount/all.length)*100):0}%"></i></div>
      </div>
    </div>
    ${attention.length?`<section class="card section-card">
      <div class="sec-head"><span class="sec-icon amber">${SEC_ICONS.alert}</span><h2>Needs attention</h2><span class="pill subtle">${attention.length}</span></div>
      <div class="attn-list">${attention.map(c=>`<div class="attn-row">
        <div class="attn-info">
          <b>${title(c)}</b>
          <div class="status">${flags(c)}<span class="pill state">${words(c.outcome||c.status)}</span><small>${esc(c.id)}</small></div>
        </div>
        ${button('case','Inspect',c.id,'soft-btn')}
      </div>`).join('')}</div>
    </section>`:''}
  </article>`
}

async function inbox(id=''){
  const all=[...queue.cases].sort((a,b)=>casePriority(a)-casePriority(b)||Number(b.unsure)-Number(a.unsure))
  const choices=['All','Urgent','Unsure','Theft','Rejected or released','With freezes',...new Set(all.map(c=>c.outcome||c.status))]
  if(!choices.includes(filter))filter='All'
  const rows=all.filter(c=>{
    switch(filter){
      case 'All':return true
      case 'Urgent':return c.urgent
      case 'Unsure':return c.unsure
      case 'Theft':return c.stolen>0||['RECOVERED','LOST','PARTIAL'].includes(c.outcome||'')
      case 'Rejected or released':return ['REJECTED','RELEASED'].includes(c.outcome||'')
      case 'With freezes':return c.freezes?.length
      default:return (c.outcome||c.status)===filter
    }
  })
  selected=id
  const optLabel=(t:string)=>['All','Urgent','Unsure','Theft','Rejected or released','With freezes'].includes(t)?t:label(t)
  view().innerHTML=`<div class="split ${id?'opened':''}"><section class="list">
    <div class="tools"><label>Filter cases<select id="filter">${choices.map(t=>`<option value="${esc(t)}" ${t===filter?'selected':''}>${esc(optLabel(t))}</option>`).join('')}</select></label>
    <small>${rows.length} of ${all.length} cases${user?.role==='admin'?' · Total AI '+cost(queue.total_cost_usd):''}</small></div>
    <div class="case-items">${rows.map(c=>`<button data-do="case" value="${esc(c.id)}" class="case ${c.id===id?'current':''}">
      <div class="case-row-top"><b>${title(c)}</b><span class="case-id">${esc(c.id)}</span></div>
      <span class="status">${flags(c)}<span class="pill state">${words(c.outcome||c.status)}</span></span>
      <span class="case-meta">Frozen: ${amount(c.frozen)} · AI ${cost(c.llm_cost_usd)}</span></button>`).join('')||hint(all.length?'No matching cases.':'No cases recorded yet.')}</div></section>
    <div id="detail">${id?button('back','Back to cases','','back')+hint('Loading case…'):renderOverview(rows)}</div></div>`
  if(id){
    const c=await api<RecordView>(url(id))
    const crumb=document.querySelector('.crumb')
    if(crumb)crumb.textContent=`Desk › ${page} › ${c.id}`
    document.getElementById('detail')!.innerHTML=button('back','Back to cases','','back')+detail(c)
  }
}

function summarySentence(c:RecordView){
  const destBanks=[...new Set((c.money||[]).map(m=>m.to_bank).filter(Boolean) as string[])]
  const srcBank=c.money?.[0]?.from_bank || c.banks?.[0]
  const otherDests=destBanks.filter(b=>b!==srcBank)
  let happened=''
  if(c.stolen>0){
    if(otherDests.length===1) happened=`${amount(c.stolen)} went to an account at ${otherDests[0]}.`
    else if(otherDests.length>1) happened=`${amount(c.stolen)} moved from ${srcBank||'the caller'} to ${otherDests.join(' and ')}.`
    else if(srcBank) happened=`${amount(c.stolen)} moved inside ${srcBank}.`
    else happened=`${amount(c.stolen)} was reported stolen.`
  }else if(c.money?.length){
    const leg=c.money[0]
    happened=`${amount(leg.amount)} was transferred ${leg.from_bank&&leg.to_bank&&leg.from_bank!==leg.to_bank?`from ${leg.from_bank} to ${leg.to_bank}`:`within ${leg.from_bank||leg.to_bank||c.banks?.[0]||'the bank'}`}.`
  }else{
    happened=`Report logged for ${c.banks?.join(', ')||'this case'}.`
  }

  const activeFreezes=(c.freezes||[]).filter(f=>f.status==='ACTIVE')
  const frozenBanks=[...new Set(activeFreezes.map(f=>f.bank).filter(Boolean))]
  const atBanks=frozenBanks.length?' at '+frozenBanks.join(', '):''
  let where=''
  if(c.outcome==='RECOVERED'){
    where=`The full ${amount(c.stolen||c.frozen)} has been returned to the caller.`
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
    return idx!=null ? button('source',id,idx,'ev-link') : `<span class="ev-tag">${esc(id)}</span>`
  }).join(' ')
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
    const extraHtml=extraCallers.map(a=>`<div class="turn from-caller">
      <div class="turn-avatar caller-av">${esc(initials(a.name||a.bank||'C'))}</div>
      <div class="turn-body">
        <div class="turn-head"><span><b>${esc([a.name||'Customer',a.bank].filter(Boolean).join(' · '))}</b> <span class="badge claim">Customer claim</span></span><time>${esc(shortTime(a.at))}</time></div>
        <p class="copy"${a.language?` lang="${esc(a.language)}"`:''}>${esc(a.message)}</p>
      </div>
    </div>`).join('')

    const turnsHtml=talk.map((t,i)=>{
      const isCaller=t.from==='CALLER'
      const caller=isCaller?callerByBank(t.bank):undefined
      const speaker=isCaller
        ? [caller?.name||'Customer', t.bank].filter(Boolean).join(' · ')
        : [t.bank||'Desk', i===lastUsIdx?'Final reply':(t.text.includes('?')?'Question':'Reply')].filter(Boolean).join(' · ')
      const badge=isCaller?'<span class="badge claim">Customer claim</span>':'<span class="badge reply">Our reply</span>'
      const ev=renderEvidenceLinks(t.evidence, evidenceIndex)
      const avText=isCaller?initials(caller?.name||t.bank||'C'):initials(t.bank||'GH')
      return `<div class="turn ${isCaller?'from-caller':'from-us'}">
        <div class="turn-avatar ${isCaller?'caller-av':'reply-av'}">${esc(avText)}</div>
        <div class="turn-body">
          <div class="turn-head"><span><b>${esc(speaker)}</b> ${badge}</span><time>${esc(shortTime(t.at))}</time></div>
          <p class="copy"${caller?.language?` lang="${esc(caller.language)}"`:''}>${esc(t.text)}</p>
          ${ev?`<div class="turn-ev">${ev}</div>`:''}
        </div>
      </div>`
    }).join('')
    bodyHtml=`<div class="thread">${extraHtml}${turnsHtml}</div>`
  }else{
    const messages=callers.filter(a=>a.message?.trim())
    count=messages.length
    if(messages.length){
      bodyHtml=`<div class="thread">${messages.map(a=>`<div class="turn from-caller">
        <div class="turn-avatar caller-av">${esc(initials(a.name||a.bank||'C'))}</div>
        <div class="turn-body">
          <div class="turn-head"><span><b>${esc([a.name||'Customer',a.bank].filter(Boolean).join(' · '))}</b> <span class="badge claim">Customer claim</span></span><time>${esc(shortTime(a.at))}</time></div>
          <p class="copy"${a.language?` lang="${esc(a.language)}"`:''}>${esc(a.message)}</p>
        </div>
      </div>`).join('')}</div>`
    }else{
      const otherBank=user?.bank && !callers.length
      bodyHtml=hint(otherBank?'Customer messages are only visible to the caller’s bank.':'No conversation recorded yet.')
    }
  }

  return `<section class="card section-card">
    <div class="sec-head"><span class="sec-icon amber">${SEC_ICONS.chat}</span><h2>Conversation</h2>${count?`<span class="pill subtle">${count}</span>`:''}</div>
    ${bodyHtml}
  </section>`
}

type VisualNode = {
  key:string, bank:string, account?:string, role:string,
  why:string[], evidence:string[], frozen:number, freezeLabel?:string, redacted:boolean
}

function matchAccount(accounts:AccountNode[], bank?:string, rawLabel?:string){
  if(!bank)return undefined
  if(rawLabel){
    const exact=accounts.find(a=>a.bank===bank && a.account && rawLabel.startsWith(a.account))
    if(exact)return exact
  }
  return accounts.find(a=>a.bank===bank && (!a.account || !rawLabel)) || accounts.find(a=>a.bank===bank)
}

function buildVisualNode(c:RecordView, bank:string|undefined, rawLabel:string|undefined, isOrigin:boolean, cashRef?:string): VisualNode {
  if(rawLabel==='CASH'){
    return {
      key:'CASH', bank:'Cash', role:'CASH',
      why:['Withdrawn as cash'], evidence:cashRef?[cashRef]:[], frozen:0, redacted:false
    }
  }
  const accounts=c.accounts||[]
  const acct=matchAccount(accounts, bank, rawLabel)
  const effectiveBank=acct?.bank || bank || 'Bank'
  const effectiveAccount=acct?.account || (rawLabel && rawLabel!=='CASH' ? rawLabel : undefined)
  const redacted=Boolean(user?.bank && effectiveBank!==user.bank && !effectiveAccount)

  const matchingFreezes=(c.freezes||[]).filter(f=>{
    if(f.bank!==effectiveBank)return false
    if(effectiveAccount && f.account)return effectiveAccount.startsWith(f.account) || f.account.startsWith(effectiveAccount)
    return true
  })
  const activeFreeze=matchingFreezes.find(f=>f.status==='ACTIVE')
  const returnedFreeze=matchingFreezes.find(f=>f.status==='RELEASED_TO_VICTIM')
  const frozenAmt=activeFreeze ? activeFreeze.amount : (acct?.frozen && !returnedFreeze ? acct.frozen : 0)
  const freezeLabel=activeFreeze
    ? `Frozen · ${amount(activeFreeze.amount)}`
    : returnedFreeze
      ? `Returned · ${amount(returnedFreeze.amount)}`
      : frozenAmt>0
        ? `Frozen · ${amount(frozenAmt)}`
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
    redacted
  }
}

function renderNodeCard(node:VisualNode, evidenceIndex:Map<string,number>){
  const rm=roleInfo(node.role)
  const ev=renderEvidenceLinks(node.evidence, evidenceIndex)
  const whyHtml=node.why.length
    ? `<p class="acct-why">${esc(node.why.join(' · '))}</p>`
    : node.redacted
      ? `<p class="acct-why muted">Other bank details hidden.</p>`
      : ''
  return `<div class="acct-card ${rm.cls}">
    <div class="acct-head">
      <span class="acct-role ${rm.cls}">${esc(rm.label)}</span>
      ${node.freezeLabel?`<span class="acct-freeze">${esc(node.freezeLabel)}</span>`:''}
    </div>
    <div class="acct-id-row">
      <b class="acct-bank">${esc(node.bank)}</b>
      ${node.account?`<span class="acct-num">${esc(node.account)}</span>`:(node.role!=='CASH'?'<span class="acct-num muted">Private</span>':'')}
    </div>
    ${whyHtml}
    ${ev?`<div class="acct-ev">${ev}</div>`:''}
  </div>`
}

function renderArrow(leg:MoneyLeg, index:number){
  return `<div class="map-arrow" id="source-${index}" tabindex="-1">
    <span class="arrow-stem" aria-hidden="true"></span>
    <span class="arrow-pill">
      <b class="arrow-amt">${amount(leg.amount)}</b>
      <span class="arrow-meta">${esc(shortTime(leg.at))}</span>
      ${leg.ref?`<span class="arrow-ref">${esc(leg.ref)}</span>`:''}
    </span>
    <span class="arrow-head" aria-hidden="true"></span>
  </div>`
}

function renderMoneyMap(c:RecordView, evidenceIndex:Map<string,number>){
  const remote=user?.bank?c.banks?.filter(b=>b!==user?.bank):[]
  const money=c.money||[]

  let mapHtml=''
  if(money.length){
    const endpoints=money.map((m,i)=>({
      from:buildVisualNode(c, m.from_bank, m.from, i===0),
      to:buildVisualNode(c, m.to_bank, m.to, false, m.ref),
      leg:m,
      index:i
    }))
    const isChain=endpoints.every((e,i)=>i===0 || e.from.key===endpoints[i-1].to.key)
    if(isChain){
      const parts:string[]=[renderNodeCard(endpoints[0].from, evidenceIndex)]
      for(const e of endpoints){
        parts.push(renderArrow(e.leg, e.index))
        parts.push(renderNodeCard(e.to, evidenceIndex))
      }
      mapHtml=`<div class="map-flow">${parts.join('')}</div>`
    }else{
      mapHtml=endpoints.map(e=>`<div class="map-flow">${renderNodeCard(e.from, evidenceIndex)}${renderArrow(e.leg, e.index)}${renderNodeCard(e.to, evidenceIndex)}</div>`).join('')
    }
  }else if(c.accounts?.length){
    const nodes=c.accounts.map(a=>buildVisualNode(c, a.bank, a.account, a.role==='CALLER'))
    mapHtml=`<div class="map-flow">${nodes.map(n=>renderNodeCard(n, evidenceIndex)).join('')}</div>`
  }else{
    mapHtml=hint('No transfers recorded.')
  }

  const freezesHtml=c.freezes?.length
    ? `<div class="freeze-list">${c.freezes.map((f,i)=>`<div class="freeze-row" id="source-${money.length+i}" tabindex="-1">
        <span class="tx-badge">${esc(f.bank)}</span>
        <div class="freeze-info">
          <div class="freeze-top"><b>${esc(f.bank)}${f.account?' '+esc(f.account):''}</b><span class="freeze-amt">${amount(f.amount)}</span></div>
          <div class="freeze-sub">
            <span class="pill state">${words(f.status)}</span>
            ${f.kind?`<span class="pill subtle">${words(f.kind)}</span>`:''}
            ${f.at||f.id||f.basis?`<small>${esc([shortTime(f.at),f.id,f.basis].filter(Boolean).join(' · '))}</small>`:''}
          </div>
        </div>
      </div>`).join('')}</div>`
    : hint('No freezes recorded.')

  return `<section class="card section-card">
    <div class="sec-head"><span class="sec-icon sky">${SEC_ICONS.flow}</span><h2>Money map</h2>${remote?.length?`<span class="pill subtle">Other banks limited</span>`:''}</div>
    ${remote?.length?hint('Other banks ('+esc(remote.join(', '))+'): details hidden.'):''}
    ${mapHtml}
    <h3 id="freezes" tabindex="-1" class="sub-head">Freezes</h3>
    ${freezesHtml}
  </section>`
}

function isKeyDecision(s:Step){
  if(s.unsure)return true
  const kind=String(s.kind||'').toUpperCase()
  const res=String(s.result||'').toUpperCase()
  if(['REPLY','ACK','ACCEPTED','LOG','NOTIFY','PING','QUEUED','RECEIVED'].includes(kind))return false
  if(['FREEZE','DECISION','JUDGE','JUDGMENT','CONFIRM','RELEASE','REFUSE','CLOSE','INTAKE','OUTCOME','RECOVERY'].includes(kind))return true
  if(['FROZEN','CONFIRMED','RELEASED','REFUSED','NO_FREEZE','REJECTED','CLOSED','RECOVERED','FAILED','WAITING','UNSURE','PARTIAL','LOST','DENIED','DECLINED'].includes(res))return true
  return false
}

function renderStepItem(s:Step, evidenceIndex:Map<string,number>){
  const ev=renderEvidenceLinks(s.evidence, evidenceIndex)
  return `<li class="step-item">
    <div class="step-meta"><span>${esc(shortTime(s.at))}${s.bank?' · '+esc(s.bank):''} · ${words(s.kind)}</span><span>Step ${esc(s.n)}</span></div>
    <h3>${esc(s.title)} <span class="result">${words(s.result)}</span></h3>
    <p class="copy">${esc(s.reason)}</p>
    ${s.unsure?`<p class="unsure-box">Unsure${typeof s.unsure==='string'?': '+esc(s.unsure):''}</p>`:''}
    ${s.documents?.length?`<div class="step-refs"><span>Rule</span> ${s.documents.map(d=>button('document',d,d,'ev-link')).join(' ')}</div>`:''}
    ${ev?`<div class="step-refs"><span>Evidence</span> ${ev}</div>`:''}
    ${s.model||s.cost_usd!=null?`<small class="step-cost">${esc(s.model||'')}${s.cost_usd!=null?' · '+cost(s.cost_usd):''}</small>`:''}
  </li>`
}

function renderDecisions(c:RecordView, evidenceIndex:Map<string,number>){
  const steps=c.steps||[]
  if(!steps.length)return `<section class="card section-card"><div class="sec-head"><span class="sec-icon teal">${SEC_ICONS.shield}</span><h2 id="timeline" tabindex="-1">Decisions</h2></div>${hint('No steps visible yet.')}</section>`
  const keySteps=steps.filter(isKeyDecision)
  const shown=keySteps.length?keySteps:steps
  const routine=keySteps.length?steps.filter(s=>!isKeyDecision(s)):[]
  return `<section class="card section-card">
    <div class="sec-head"><span class="sec-icon teal">${SEC_ICONS.shield}</span><h2 id="timeline" tabindex="-1">Decisions</h2><span class="pill subtle">${shown.length} key</span></div>
    <ol class="timeline">${shown.map(s=>renderStepItem(s, evidenceIndex)).join('')}</ol>
    ${routine.length?`<details class="all-steps"><summary>Show all steps (${routine.length} routine)</summary><ol class="timeline">${steps.map(s=>renderStepItem(s, evidenceIndex)).join('')}</ol></details>`:''}
  </section>`
}

function detail(c:RecordView){
  const steps=c.steps||[]
  const evidenceIndex=new Map<string,number>()
  ;(c.money||[]).forEach((m,i)=>{if(m.ref)evidenceIndex.set(m.ref,i)})
  ;(c.freezes||[]).forEach((f,i)=>{if(f.id)evidenceIndex.set(f.id,(c.money?.length||0)+i)})
  const dateStr=extractDate(c)
  const statusText=c.outcome?label(c.outcome):label(c.status)
  const freezePct=c.stolen>0?Math.min(100,Math.round((c.frozen/c.stolen)*100)):0
  const cashPct=c.stolen>0?Math.min(100,Math.round((c.cash_out/c.stolen)*100)):0

  return `<article class="case-article">
    <section class="card case-top">
      <div class="top-meta">
        <small>Run ${esc(c.run)} · ${esc(c.id)}${dateStr?' · '+esc(dateStr):''}</small>
        <span class="cost-chip">${user?.role==='bank'?'Bank':'Total'} AI <b>${cost(c.llm_cost_usd)}</b></span>
      </div>
      <h1>${title(c)}</h1>
      <div class="status">
        ${flags(c)}
        <span class="pill state">${esc(statusText)}</span>
        ${c.outcome&&c.status?`<span class="pill subtle">${words(c.status)}</span>`:''}
      </div>
      <p class="summary-lead">${esc(summarySentence(c))}</p>
      <div class="top-actions">
        <div class="jump">${button('timeline','Review decisions')}${button('freezes','Check freezes')}</div>
        ${c.linked?.length?`<div class="linked"><span>Linked</span>${c.linked.map(id=>button('case',id,id,'ev-link')).join(' ')}</div>`:''}
      </div>
    </section>

    <section class="kpi-grid" aria-label="Case totals">
      <div class="kpi-card">
        <div class="kpi-top"><span>Stolen</span><span class="kpi-badge slate">Reported</span></div>
        <div class="kpi-val">${amount(c.stolen)}</div>
        <div class="bar"><i style="width:${c.stolen>0?100:0}%"></i></div>
      </div>
      <div class="kpi-card ${c.frozen>0?'hero':''}">
        <div class="kpi-top"><span>Frozen</span><span class="kpi-badge ${c.frozen>0?'hero-pill':'teal'}">${freezePct}%</span></div>
        <div class="kpi-val">${amount(c.frozen)}</div>
        <div class="bar"><i style="width:${freezePct}%"></i></div>
      </div>
      <div class="kpi-card">
        <div class="kpi-top"><span>Cashed out</span><span class="kpi-badge ${c.cash_out>0?'rose':'slate'}">${cashPct}%</span></div>
        <div class="kpi-val">${amount(c.cash_out)}</div>
        <div class="bar ${c.cash_out>0?'rose-bar':''}"><i style="width:${cashPct}%"></i></div>
      </div>
    </section>

    ${renderConversation(c, evidenceIndex)}
    ${renderMoneyMap(c, evidenceIndex)}
    ${renderDecisions(c, evidenceIndex)}

    <section class="card section-card">
      <div class="sec-head"><span class="sec-icon slate">${SEC_ICONS.edit}</span><h2>Correct a decision</h2></div>
      ${c.corrections?.map(x=>`<p class="copy correction-note">${esc(x.bank)} · ${esc(x.reason)}</p>`).join('')||hint('No corrections recorded.')}
      ${user?.role==='bank'&&steps.length?`<form id="correction"><label>Wrong decision<select name="step" required>${steps.map(s=>`<option value="${esc(s.n)}">${esc(s.n)} · ${esc(s.title||s.kind)}</option>`).join('')}</select></label>
        <label>Why was it wrong?<textarea required name="reason"></textarea></label><button class="primary">Record correction</button></form>`:''}
    </section>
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
    else if(status===404&&selected){selected='';await inbox()}
    if(status===401&&initial)return
    alertText(status===401?(hadSession?'Your session ended. Sign in again.':'Check your email and password.'):
      e instanceof Failure?e.message:'Could not reach the portal. Check your connection and try again.')
  }finally{
    main.inert=false
    main.removeAttribute('aria-busy')
    busy=false
  }
}
main.onclick=e=>{
  const b=(e.target as Element).closest<HTMLButtonElement>('button[data-do]')
  if(!b)return
  const id=b.value
  if(b.dataset.do==='timeline'||b.dataset.do==='freezes'||b.dataset.do==='source'){
    const h=document.getElementById(b.dataset.do==='source'?'source-'+id:b.dataset.do)
    if(h){h.focus();h.scrollIntoView({block:'center',behavior:'smooth'})}
    return
  }
  if(b.dataset.do==='live'){
    livePoll=!livePoll
    b.classList.toggle('on',livePoll)
    b.setAttribute('aria-pressed',String(livePoll))
    b.innerHTML=`<i aria-hidden="true"></i>${livePoll?'Live · 10s':'Live off'}`
    syncPoll()
    return
  }
  void action(async()=>{
    switch(b.dataset.do){
      case 'evfail':{
        const evData=await api<{failures:EventFailure[]}>('/event-failures')
        const box=document.getElementById('ev-fail-list')
        if(box)box.innerHTML=evData.failures?.length
          ? evData.failures.map(f=>`<section class="row"><div><b>${esc(f.kind||f.event_id||'Event')}</b> · <span class="pill urgent">${esc(label(f.status||'FAILED'))}</span><br><small>${esc([f.bank,shortTime(f.at),f.error||f.reason].filter(Boolean).join(' · '))}</small></div></section>`).join('')
          : hint('No event delivery failures.')
        return
      }
      case 'document':{
        const d=(await api<Documents>('/documents')).documents.find(d=>d.id===id)
        const dialog=document.createElement('dialog')
        dialog.innerHTML=`<form method="dialog"><button>Close</button></form><h2>${esc(id)} ${esc(d?.title)}</h2><p class="copy">${esc(d?.body||'No text available for this reference.')}</p>`
        dialog.onclose=()=>dialog.remove()
        main.append(dialog)
        dialog.showModal()
        return
      }
      case 'signup':return signIn(true)
      case 'login':return signIn()
      case 'logout':await api('/logout','POST');return signIn()
      case 'refresh':return session()
      case 'nav':page=id;selected='';filter='All';return load()
      case 'back':return inbox()
      case 'case':
        if(page!=='Cases'){page='Cases';shell()}
        if(!queue.cases.some(c=>c.id===id)||!b.classList.contains('case'))filter='All'
        return inbox(id)
      case 'suspend':
      case 'approve':{
        const suspend=b.dataset.do==='suspend'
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
  }
}
main.onchange=e=>{
  const s=e.target as HTMLSelectElement
  if(s.id==='filter'){filter=s.value;void action(()=>inbox())}
}
main.onsubmit=e=>{
  if((e.target as HTMLFormElement).method==='dialog')return
  e.preventDefault()
  const form=e.target as HTMLFormElement
  const data=Object.fromEntries(new FormData(form)) as Record<string,string>
  void action(async()=>{
    if(form.id==='login'||form.id==='signup'){
      user=await api<Session>('/'+form.id,'POST',data)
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
window.addEventListener('pageshow',e=>{if(e.persisted)location.reload()})
void action(session,true)

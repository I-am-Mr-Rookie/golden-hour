import '@fontsource-variable/anek-latin'
import '@fontsource-variable/anek-bangla'
import '@fontsource-variable/sometype-mono'
import './desk.css'

type Session = {role: 'admin'|'bank', bank: string|null, status: string, email: string}
type Bank = Session & {id:number}
type Notice = {id:number,title:string,body:string}
type Documents = {documents:{id:string,title:string,issuer:string,body:string|null}[]}
type Step = {n:number,at:string,kind:string,title:string,result:string,reason:string,documents:string[],evidence:string[],unsure?:string,model?:string,cost_usd?:number,bank?:string}
type RecordView = {
  id:string, run:string, status:string, outcome:string|null, urgent:boolean, unsure:boolean,
  banks:string[], stolen:number, frozen:number, cash_out:number, llm_cost_usd:number,
  callers:{name:string,bank:string,message:string,language:string}[], steps:Step[],
  freezes:{id?:string,bank:string,account?:string,amount:number,status:string,basis?:string,kind?:string,at?:string}[],
  money:{from?:string,to?:string,from_bank?:string,to_bank?:string,amount:number,at:string,ref?:string}[],
  linked:string[], corrections:{bank:string,reason:string}[]
}
type Queue = {cases:RecordView[], total_cost_usd:number, failures?:{case_id?:string,at?:string,bank?:string,kind:string,result:string}[]}
const main = document.querySelector('main')!
const brand = '<strong class="brand"><svg width="26" height="26" viewBox="0 0 26 26" aria-hidden="true"><rect width="26" height="26" rx="7" fill="#163f3b"/><path d="M5 17h16M7 14a6 6 0 0 1 12 0M13 5v2" stroke="#ffca60" stroke-width="2" fill="none"/></svg>Golden Hour</strong>'
const esc = (v:unknown) => String(v ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;')
const words = (v:unknown) => esc(String(v??'').replaceAll('_',' ').toLowerCase())
const cost = (n?:number) => Number.isFinite(n) ? '$'+Number(n).toLocaleString('en-US',{minimumFractionDigits:2,maximumFractionDigits:8}) : 'Not reported'
const amount = (n:unknown) => typeof n==='number' && Number.isFinite(n) ? 'BDT '+n.toLocaleString('en-IN') : 'Not reported'
function title(c:RecordView){
  const first=c.money?.[0]
  const route=first?.from_bank&&first.to_bank ? first.from_bank+' to '+first.to_bank : c.banks?.join(' / ')
  return esc(route||c.id)+(c.stolen>0?' · '+amount(c.stolen):'')
}
const hint = (s:string) => `<p class="hint">${s}</p>`
const button = (action:string,label:string,value:unknown='',cls='') => `<button type="button" class="${cls}" data-do="${action}" value="${esc(value)}">${esc(label)}</button>`
const url = (id:string) => '/cases/'+encodeURIComponent(id)
let user:Session|null=null, page='Cases', filter='All', selected='', queue:Queue
let busy=false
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
  user=null
  selected=''
  filter='All'
  page='Cases'
  queue={cases:[],total_cost_usd:0}
  main.innerHTML=`<div class="entry"><section>${brand}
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
  main.innerHTML=`<div class="desk"><aside>${brand}<small>${esc(u.bank||'Administration')}</small>
   <nav>${active?tabs.map(t=>button('nav',t,t,t===page?'current':'')).join(''):''}</nav>
   <footer>${esc(u.email)}${button('logout','Sign out')}</footer></aside>
   <div class="surface"><header><b>${active?page:'Bank access'}</b>${button('refresh',active?'Refresh':'Check status')}</header>
   <div role="alert"></div><div id="view">${active?hint('Loading records…'):`<article><h1>${u.status==='pending'?'Waiting for approval':'Access suspended'}</h1>${hint('Only an administrator can approve bank access.')}</article>`}</div></div></div>`
}
const view=()=>document.getElementById('view')!
async function load(){
  shell()
  if(user?.status!=='approved')return
  if(page==='Banks'){
    const {banks}=await api<{banks:Bank[]}>('/banks')
    banks.sort((a,b)=>Number(b.status==='pending')-Number(a.status==='pending'))
    view().innerHTML=`<article><h1>Bank access</h1>${hint('Suspending access signs officers out. Case handling continues.')}
    ${banks.map(b=>`<section class="row"><div><b>${esc(b.bank)}</b> · ${esc(b.status)}<br>${esc(b.email)}</div>
      ${b.status==='approved'?button('suspend','Suspend',b.id):button('approve','Approve',b.id,'primary')}</section>`).join('')||hint('No banks have requested access.')}</article>`
  }else if(page==='Documents'){
    const {documents}=await api<Documents>('/documents')
    view().innerHTML=`<article><h1>Bank documents</h1>${hint('Read only. Issued by the banks and the city.')}
      ${documents.map(d=>`<details><summary>${esc(d.issuer)} · ${esc(d.id)} · ${esc(d.title)}</summary><p class="copy">${esc(d.body||'Only the document details are available.')}</p></details>`).join('')||hint('No documents available.')}</article>`
  }else if(page==='Notices'){
    const {notices}=await api<{notices:Notice[]}>('/notices')
    view().innerHTML=`<article><h1>Bank notices</h1>${hint('These answers help customers. They cannot authorize a freeze.')}
      <details><summary>Add notice</summary>${noticeForm()}</details>
      ${notices.map(n=>`<details><summary>${esc(n.title)}</summary>${noticeForm(n)}</details>`).join('')||hint('No notices published.')}</article>`
  }else{
    queue=await api<Queue>('/cases')
    if(page==='Failures'){
      view().innerHTML=`<article><h1>Failed actions</h1>${queue.failures?.map(f=>`<section class="row"><div><b>${esc(f.kind)}</b> · ${esc(f.result)}<br>${esc(f.bank)} ${esc(f.at)}</div>${f.case_id?button('case',f.case_id,f.case_id):''}</section>`).join('')||hint('No failures recorded.')}</article>`
    }else await inbox(selected)
  }
}
function noticeForm(n?:Notice){
  return `<form data-id="${esc(n?.id)}" class="notice"><label>Title<input required name="title" value="${esc(n?.title)}"></label>
   <label>Answer<textarea required name="body">${esc(n?.body)}</textarea></label>
   <div><button class="primary">${n?'Save changes':'Publish notice'}</button> ${n?button('delete','Remove',n.id):''}</div></form>`
}
function flags(c:RecordView){
  return (c.urgent?'<strong class="urgent">Urgent</strong> ':'')+(c.unsure?'<strong class="unsure">Unsure</strong> ':'')
}
async function inbox(id=''){
  const all=queue.cases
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
  view().innerHTML=`<div class="split ${id?'opened':''}"><section class="list">
    <div class="tools"><label>Filter cases<select id="filter">${choices.map(t=>`<option value="${esc(t)}" ${t===filter?'selected':''}>${esc(t)}</option>`).join('')}</select></label>
    <small>${rows.length} of ${all.length} cases${user?.role==='admin'?' · Total AI '+cost(queue.total_cost_usd):''}</small></div>
    ${rows.map(c=>`<button data-do="case" value="${esc(c.id)}" class="case ${c.id===id?'current':''}">
      <b>${title(c)}</b>
      <span class="status">${flags(c)} <span>${words(c.outcome||c.status)}</span></span>
      <span>Frozen: ${amount(c.frozen)}</span>
      <small>${esc(c.id)} · AI ${cost(c.llm_cost_usd)}</small></button>`).join('')||hint(all.length?'No matching cases.':'No cases recorded yet.')}</section>
    <div id="detail">${id?button('back','Back to cases','','back')+hint('Loading case…'):hint(rows.length?'Choose a case to review the decisions and money trail.':'')}</div></div>`
  if(id){
    const c=await api<RecordView>(url(id))
    document.getElementById('detail')!.innerHTML=button('back','Back to cases','','back')+detail(c)
  }
}

function detail(c:RecordView){
  const steps=c.steps||[]
  const messages=c.callers?.filter(a=>a.message?.trim())||[]
  const last=steps.at(-1)
  const doubt=c.unsure?[...steps].reverse().find(s=>s.unsure):null
  const remote=user?.bank?c.banks?.filter(b=>b!==user?.bank):[]
  const evidence=[...(c.money||[]).map(m=>m.ref),...(c.freezes||[]).map(f=>f.id)]
  return `<article><small>Run ${esc(c.run)} · ${esc(c.id)}</small>
    <h1>${title(c)}${c.frozen>0?' · '+amount(c.frozen)+' frozen':''}</h1><div class="status">${flags(c)} <span>${words(c.status)} ${words(c.outcome)}</span>
    <span>${user?.role==='bank'?'Bank':'Total'} AI cost <b>${cost(c.llm_cost_usd)}</b></span></div>
    ${last?`<p class="latest"><b>Latest: ${esc(last.title||last.kind)}</b> · ${words(last.result)}</p><p>${esc(last.reason)}</p>`:''}
    ${doubt?`<p class="unsure">Step ${esc(doubt.n)}: ${esc(typeof doubt.unsure==='string'?doubt.unsure:doubt.reason)}</p>`:''}
    <div class="jump">${button('timeline','Review decisions')}${button('freezes','Check freezes')}</div>
    ${c.linked?.length?`<p>Linked cases ${c.linked.map(id=>button('case',id,id)).join(' ')}</p>`:''}
    <h2>Money map</h2>
    ${remote?.length?hint('Shared by '+esc(remote.join(', '))+': amount, time and status only.'):''}
    <dl>${[['Stolen',c.stolen],['Frozen',c.frozen],['Cashed out',c.cash_out]].map(([k,v])=>`<div><dt>${k}</dt><dd>${amount(v)}</dd></div>`).join('')}</dl>
    ${c.money?.map((m,i)=>`<div class="leg" id="source-${i}" tabindex="-1">
      <div>${esc(m.from_bank)}<b>${esc(m.from||'Private')}</b></div>
      <div class="arrow"><small>${m.to==='CASH'?'Cashed out':'Moved'}</small>${amount(m.amount)}<i aria-label="to"></i></div>
      <div>${esc(m.to_bank)}<b>${esc(m.to||'Private')}</b></div>
      <small>${esc(m.at)} ${esc(m.ref)}</small></div>`).join('')||hint('No transfers recorded.')}
    <h3 id="freezes" tabindex="-1">Freezes</h3>${c.freezes?.map((f,i)=>`<p id="source-${(c.money?.length||0)+i}" tabindex="-1"><b>${esc(f.bank)} ${esc(f.account)} · ${amount(f.amount)}</b> ${f.status==='ACTIVE'?'held':words(f.status)} ${words(f.kind)}<br><small>${esc(f.at)} ${esc(f.id)} ${esc(f.basis)}</small></p>`).join('')||hint('No freezes recorded.')}
    <h2 id="timeline" tabindex="-1">Decision timeline</h2>
    <ol>${steps.map(s=>`<li><small>${esc(s.n)} · ${esc(s.at)} ${esc(s.bank)} · ${words(s.kind)}</small>
      <h3>${esc(s.title)} <span class="result">${words(s.result)}</span></h3><p class="copy">${esc(s.reason)}</p>
      ${s.unsure?`<p class="unsure">Unsure${typeof s.unsure==='string'?': '+esc(s.unsure):''}</p>`:''}
      ${s.documents?.length?hint('Documents: '+s.documents.map(d=>button('document',d,d)).join(' ')):''}
      ${s.evidence?.length?hint('Evidence: '+s.evidence.map(id=>evidence.includes(id)?button('source',id,evidence.indexOf(id)):esc(id)).join(', ')):''}
      ${s.model||s.cost_usd!=null?hint(esc(s.model)+' '+cost(s.cost_usd)):''}</li>`).join('')||hint('No steps visible yet.')}</ol>
    ${messages.length?'<h2>Caller messages</h2>'+messages.map(a=>`<p><b>${esc(a.bank)} ${esc(a.name)}</b></p><p class="copy" lang="${esc(a.language)}">${esc(a.message)}</p>`).join(''):''}
    <h2>Officer corrections</h2>${c.corrections?.map(x=>`<p class="copy">${esc(x.bank)} · ${esc(x.reason)}</p>`).join('')||hint('No corrections recorded.')}
    ${user?.role==='bank'&&steps.length?`<form id="correction"><label>Wrong decision<select name="step" required>${steps.map(s=>`<option value="${esc(s.n)}">${esc(s.n)} · ${esc(s.title||s.kind)}</option>`).join('')}</select></label>
      <label>Why was it wrong?<textarea required name="reason"></textarea></label><button class="primary">Record correction</button></form>`:''}</article>`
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
    const h=document.getElementById(b.dataset.do==='source'?'source-'+id:b.dataset.do)!
    h.focus()
    h.scrollIntoView({block:'start'})
    return
  }
  void action(async()=>{
    switch(b.dataset.do){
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

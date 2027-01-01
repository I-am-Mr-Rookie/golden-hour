// Run from web/ with Playwright and Chromium on the build machine. No network.
import assert from 'node:assert/strict'
import {chromium} from 'playwright'
import portable from '@sparticuz/chromium'
const browser=await chromium.launch({args:portable.args,executablePath:await portable.executablePath()})
try {
  const page=await browser.newPage()
  page.setDefaultTimeout(3500)
  const errors=[]
  page.on('pageerror',e=>errors.push(e.name))
  page.on('dialog',d=>d.accept())
  const click=name=>page.getByRole('button',{name,exact:true}).click()
  const see=text=>page.getByText(text,{exact:true}).first().waitFor()
  const shot=async name=>{
    await page.evaluate(()=>document.fonts.ready)
    await page.waitForTimeout(220)
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
    await page.screenshot({path:'../target/'+name+'.png'})
  }
  let user,notices=[],status='pending',denied=false,empty=false
  const bank={role:'bank',bank:'DOEL',email:'review@example.invalid'}
  const other={id:'Related',status:'CLOSED',outcome:'REJECTED',banks:['DOEL'],llm_cost_usd:0}
  const record={id:'Review',run:'Offline preview',status:'OPEN',urgent:true,unsure:true,banks:['DOEL','SKY'],
    steps:[{n:1,title:'Check transfer',kind:'TRACE',bank:'DOEL',result:'WAITING',reason:'Waiting for confirmation.',documents:['Policy'],evidence:['Receipt'],unsure:'Recipient not verified.'}],
    money:[{from_bank:'DOEL',to_bank:'SKY',amount:731,from:'Local source',at:'08:41'},
      {from_bank:'SKY',to_bank:'DOEL',amount:514,to:'Local receiver',at:'08:44'},
      {from_bank:'DOEL',to_bank:'DOEL',amount:231,from:'Local receiver',to:'Local branch',ref:'Receipt',at:'08:46'},
      {from_bank:'DOEL',to_bank:'CASH',amount:31,from:'Local branch',to:'CASH',at:'08:48'}],
    accounts:[{bank:'DOEL',account:'Local source',role:'CALLER'},
      {bank:'DOEL',account:'Local receiver',role:'SUSPECTED',frozen:150},
      {bank:'DOEL',account:'Local branch',role:'PASSED'},
      {bank:'SKY',role:'CALLER'},{bank:'SKY',role:'SUSPECTED',frozen:217}],
    freezes:[{bank:'SKY',status:'ACTIVE',amount:217},
      {bank:'DOEL',account:'Local receiver',status:'ACTIVE',amount:90},
      {bank:'DOEL',account:'Local receiver',status:'ACTIVE',amount:60}],
    callers:[{language:'bn',message:'নথি পরীক্ষা করুন।'},{message:''}],stolen:731,frozen:367,cash_out:31,
    linked:['Related'],llm_cost_usd:0.0007,corrections:[]}
  await page.route('**/*',async route=>{
    const req=route.request()
    const path=new URL(req.url()).pathname
    const method=req.method()
    const data=req.postDataJSON()
    const ok=json=>route.fulfill({json})
    if(['/', '/desk.css','/desk.js'].includes(path))return route.fulfill({path:'dist'+(path==='/'?'/index.html':path)})
    if(path==='/api/signup'){user={...bank,status};return ok(user)}
    if(path==='/api/login'){user={role:'admin',email:'desk@example.invalid',status:'approved'};return ok(user)}
    if(path==='/api/logout'){user=null;return ok({ok:true})}
    if(!user||denied)return route.fulfill({status:denied?403:401,json:{message:'Access denied.'}})
    if(path==='/api/me')return ok(user)
    if(path==='/api/banks')return ok({banks:[{...bank,id:8,status}]})
    if(path==='/api/banks/8'){status=data.status;return ok({status})}
    if(path==='/api/cases')return ok({cases:empty?[]:[record,other],total_cost_usd:0.0007,failures:[{case_id:record.id,kind:'Retry',result:'Failed'}]})
    if(path==='/api/event-failures')return ok({failures:[]})
    if(path==='/api/ai/status')return ok({enabled:true,primary:{provider:'openai',mode:'official',small_model:'demo-small',strong_model:null},backup:null})
    if(path==='/api/cases/Review')return ok(record)
    if(path==='/api/cases/Related')return ok(other)
    if(path==='/api/cases/Review/corrections'){record.corrections.push({...data,bank:bank.bank});return ok(data)}
    if(path==='/api/documents')return ok({documents:[{id:'Policy',title:'Rules',issuer:'CITY',body:null}]})
    if(path.startsWith('/api/notices')){
      if(method==='GET')return ok({notices})
      notices=method==='DELETE'?[]:[{id:7,...data}]
      return ok({ok:true})
    }
    errors.push('unexpected request')
    return route.abort()
  })
  const fill=async()=>{
    await page.getByLabel('Email').fill(bank.email)
    await page.getByLabel('Password').fill(crypto.randomUUID())
  }
  await page.goto('https://desk.invalid')
  await see('Sign in')
  await shot('login')
  await click('Request bank access')
  await page.locator('select[name=bank]').selectOption(bank.bank)
  await fill()
  await click('Request approval')
  await see('Waiting for approval')
  assert.equal(await page.locator('.case').count(),0)
  user.status='approved'
  await click('Check status')
  for(const width of [1280,390,360,320]){
    await page.setViewportSize({width,height:820})
    await page.locator('#filter').selectOption('Unsure')
    await page.locator('.case').first().click()
    await page.locator('#timeline').waitFor()
    await see('BDT 731')
    const remote=page.locator('.ledger-acct').filter({has:page.getByText('SKY',{exact:true})})
    const receiver=page.locator('.ledger-acct').filter({has:page.getByText('Local receiver',{exact:true})})
    assert.deepEqual({
      summaryMentionsCash:/\bCASH\b/.test(await page.locator('.summary-strip').innerText()),
      remoteRoles:await remote.locator('.dot-pill').allTextContents(),
      remoteFreezeBadges:await remote.locator('.freeze-pill').count(),
      receiverFreeze:await receiver.locator('.freeze-pill').innerText(),
    },{summaryMentionsCash:false,remoteRoles:['Unsure'],remoteFreezeBadges:0,receiverFreeze:'Frozen · BDT 150'})
    await shot('bank'+width)
    assert.equal(await page.locator('img').count(),0)
    if(width<901)await click('Back to cases')
    else await click('Cases')
  }
  record.callers[0].message='<img src=x>'
  await page.locator('.case').first().click()
  await see('<img src=x>')
  assert.equal(await page.locator('img').count(),0)
  await click('Review decisions')
  assert(await page.locator('#timeline').evaluate(h=>h===document.activeElement))
  await click('Policy')
  await see('No text available for this reference.')
  await click('Close')
  await click('Receipt')
  assert(await page.locator('#source-2').evaluate(h=>h===document.activeElement))
  await click('Related')
  await page.getByRole('heading',{name:'DOEL',exact:true}).waitFor()
  await click('Back to cases')
  await page.locator('.case').first().click()
  await page.getByLabel('Why was it wrong?').fill('Missing evidence')
  await click('Record correction')
  await see('DOEL · Step 1: Missing evidence')
  await click('Notices')
  await page.getByText('Add notice').click()
  await page.getByLabel('Title').fill('Hours')
  await page.getByLabel('Answer').fill('Open')
  await click('Publish notice')
  await page.getByText('Hours',{exact:true}).click()
  await page.locator('details[open] textarea').fill('Changed')
  await click('Save changes')
  await page.getByText('Hours',{exact:true}).click()
  assert.equal(notices[0].body,'Changed')
  await click('Remove')
  await see('No notices published.')
  await click('Documents')
  await page.locator('summary').click()
  await see('Only the document details are available.')
  await click('Sign out')
  await fill()
  await click('Sign in')
  await page.setViewportSize({width:1280,height:820})
  await click('Banks')
  await click('Approve')
  await shot('admin')
  await click('Suspend')
  await see('Approve')
  assert.equal(status,'suspended')
  await click('Failures')
  await click('Review')
  await page.locator('#timeline').waitFor()
  empty=true
  await click('Cases')
  await see('No cases recorded yet.')
  denied=true
  await click('Refresh')
  await see('Access denied.')
  denied=false
  await fill()
  await click('Sign in')
  await see('No cases recorded yet.')
  user=null
  await click('Refresh')
  await see('Your session ended. Sign in again.')
  assert.deepEqual(errors,[])
  console.log('Browser checks passed')
} finally {await browser.close()}

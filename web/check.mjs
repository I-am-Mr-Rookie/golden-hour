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
    money:[{from_bank:'DOEL',to_bank:'SKY',amount:731}],freezes:[{bank:'SKY',status:'ACTIVE',amount:217}],
    callers:[{language:'bn',message:'নথি পরীক্ষা করুন। <img src=x>'}],stolen:731,frozen:217,cash_out:0,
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
    if(path==='/api/cases/Review')return ok(record)
    if(path==='/api/cases/Related')return ok(other)
    if(path==='/api/cases/Review/corrections'){record.corrections.push({...data,bank:bank.bank});return ok(data)}
    if(path==='/api/documents')return ok({documents:[{title:'Rules',issuer:'CITY',body:null}]})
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
  for(const width of [1280,360,320]){
    await page.setViewportSize({width,height:820})
    await page.locator('#filter').selectOption('Unsure')
    await page.locator('.case').first().click()
    await see('Decision timeline')
    await shot('bank'+width)
    assert.equal(await page.locator('img').count(),0)
    if(width<901)await click('Back to cases')
    else await click('Cases')
  }
  await page.locator('.case').first().click()
  await click('Related')
  await page.getByRole('heading',{name:'Related'}).waitFor()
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
  await see('Decision timeline')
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
  await see('Access denied.')
  assert.deepEqual(errors,[])
  console.log('Browser checks passed')
} finally {await browser.close()}

/* Recodeing-chan: optional, read-only companion. Original vector artwork. */
(function(){
const api=(function chanFactory() {
  "use strict";
  const LABELS = Object.freeze({
    offline:"Session unavailable",idle:"Ready when you are",sleep:"Taking a little nap",thinking:"Thinking…",
    reading:"Reading files",searching:"Searching",coding:"Writing code",running:"Running a tool",
    waiting:"Waiting for you",responding:"Writing a reply",done:"Turn finished",error:"Something went wrong",
    stopped:"Turn stopped",pet:"♡ Headpat!"
  });
  const categories = new Map();
  for (const [pose, names] of Object.entries({
    reading:"read_file batch_read list_files recall_read Read LS inspect_media",
    searching:"find_files search_code recall_search search_web fetch_page Grep Glob grep glob WebSearch WebFetch",
    coding:"write_file edit_file patch_files Write Edit MultiEdit NotebookEdit delegate_edit delegate_edits",
    running:"execute_command vm_exec Bash command_status stop_command delegate_investigation delegate_investigations Task"
  })) for (const name of names.split(" ")) categories.set(name,pose);
  const number = n => Number.isSafeInteger(n) && n >= 0 ? n : null;
  const money = n => typeof n === "number" && Number.isFinite(n) && n >= 0 ? n : null;
  const identifier = s => typeof s === "string" && s.length > 0 && s.length <= 256 ? s : null;
  const fresh = now => ({phase:"offline",tools:new Map(),overflow:false,question:null,used:null,window:null,cost:null,settledAt:now,releaseAt:0,after:"idle",reactionUntil:0});
  function clearWork(s) { s.tools.clear(); s.overflow=false; s.question=null; }
  function begin(s, now) { clearWork(s); s.phase="thinking"; s.releaseAt=0; s.reactionUntil=0; s.settledAt=now; }
  function settle(s, phase, now, after="idle") {
    clearWork(s); s.phase=phase; s.releaseAt=now+5000; s.after=after; s.reactionUntil=0; s.settledAt=now;
  }
  function idle(s, now) {
    clearWork(s);
    if (s.releaseAt > now) return;
    if (s.phase !== "idle") s.settledAt=now;
    s.phase="idle"; s.releaseAt=0;
  }
  function offline(s, now) {
    clearWork(s);
    if (s.releaseAt > now && ["done","error","stopped"].includes(s.phase)) {s.after="offline";return;}
    s.phase="offline"; s.releaseAt=0; s.reactionUntil=0; s.settledAt=now;
  }
  function reset(s, now) {Object.assign(s,fresh(now));}
  function observe(s,e,now) {
    if (!e || typeof e!=="object" || e.parent_tool_use_id != null) return;
    if (e.type==="dashboard") {
      if (e.subtype==="ready") {reset(s,now);idle(s,now);}
      if (e.subtype==="error") settle(s,"error",now,"offline");
      if (e.subtype==="closed") offline(s,now);
      return;
    }
    if (e.type==="system") {
      switch(e.subtype) {
        case "init": reset(s,now);begin(s,now);break;
        case "tool_started": {
          const id=identifier(e.tool_use_id);
          if (id && (s.tools.has(id) || s.tools.size<256)) s.tools.set(id,categories.get(e.name)||"running");
          else s.overflow=true;
          s.phase="thinking";s.releaseAt=0;
          break;
        }
        case "ask": s.question=identifier(e.id);s.phase="waiting";s.releaseAt=0;break;
        case "ask_closed": if((s.question!==null&&s.question===e.id)||(s.question===null&&s.phase==="waiting")){s.question=null;s.phase="thinking";}break;
        case "meter": s.used=number(e.context_used);s.window=number(e.context_window);s.cost=money(e.total_cost_usd);break;
        case "turn_failed": settle(s,"error",now);break;
        case "turn_finished": settle(s,e.stop_reason==="end_turn"?"done":"stopped",now);break;
        case "idle": idle(s,now);break;
        case "gate": if(e.verdict==="blocked")s.reactionUntil=now+2200;break;
      }
      return;
    }
    if (e.type==="user") {
      const blocks=Array.isArray(e.message?.content)?e.message.content:[];
      if(blocks.some(b=>b?.type==="text")) {
        // A punch-in can arrive during live work. Do not discard in-flight tool IDs.
        if(!s.tools.size&&!s.overflow&&!s.question)begin(s,now);
      }
      for(const b of blocks) if(b?.type==="tool_result") {
        const id=identifier(b.tool_use_id);
        if(id)s.tools.delete(id);
        if(b.is_error===true)s.reactionUntil=now+2200;
        if(!s.question)s.phase="thinking";
      }
      return;
    }
    if (e.type==="assistant") {
      const blocks=Array.isArray(e.message?.content)?e.message.content:[];
      if(!s.question&&!s.tools.size&&!s.overflow)
        s.phase=blocks.some(b=>b?.type==="tool_use")?"thinking":"responding";
      return;
    }
    if(e.type==="stream_event"&&!s.question&&!s.tools.size&&!s.overflow) {
      if(e.event?.delta?.type==="text_delta")s.phase="responding";
      else if(e.event?.type==="message_start"||e.event?.delta?.type==="thinking_delta")s.phase="thinking";
      return;
    }
    if(e.type==="result") {
      if(e.is_error===true)settle(s,e.subtype==="error_cancelled"?"stopped":"error",now,"offline");
      else offline(s,now);
    }
  }
  function status(s,label,now) {
    if(["Preparing","Starting new session"].includes(label)){reset(s,now);return;}
    if(["Disconnected","Session ended"].includes(label)){offline(s,now);return;}
    if(label==="Interrupted"){settle(s,"error",now,"offline");return;}
    if(label==="Turn failed"){if(s.phase!=="error")settle(s,"error",now);return;}
    if(label==="Stopped"){if(s.phase!=="stopped")settle(s,"stopped",now);return;}
    if(label==="Ready"){idle(s,now);return;}
    if(label==="Needs attention"&&!s.question){s.phase="waiting";s.releaseAt=0;return;}
    if(label==="Working"&&s.phase==="waiting"&&!s.question){s.phase="thinking";return;}
    if(label==="Working"&&["idle","offline","done","error","stopped"].includes(s.phase))begin(s,now);
  }
  function snapshot(s,now) {
    let pose=s.phase;
    if(s.releaseAt&&now>=s.releaseAt){s.phase=s.after;s.releaseAt=0;s.settledAt=now;pose=s.phase;}
    if(s.question!==null||pose==="waiting")pose="waiting";
    else if(s.reactionUntil>now&&pose==="thinking")pose="error";
    else if(s.overflow)pose="running";
    else if(s.tools.size)pose=Array.from(s.tools.values()).at(-1);
    else if(pose==="idle"&&now-s.settledAt>=90000)pose="sleep";
    return {pose,used:s.used,window:s.window,cost:s.cost};
  }
  // Validate the read-only desktop projection independently of the transport.
  function clean(v) {
    return {pose:typeof v?.pose==="string"&&Object.hasOwn(LABELS,v.pose)&&v.pose!=="pet"?v.pose:"offline",
      used:number(v?.used),window:number(v?.window),cost:money(v?.cost)};
  }
  function mount(host, {desktop=false,onClose,onFloat}={}) {
    host.classList.add("recode-chan",desktop?"chan-desktop":"chan-inline");
    host.innerHTML=`
      <div class="chan-top"><span class="chan-brand"><i></i> RECODEING<span class="chan-dim">-CHAN</span></span>
      <div class="chan-buttons"><button type="button" class="chan-float" title="Float on desktop" aria-label="Float on desktop" hidden>↗</button><button type="button" class="chan-close" aria-label="Hide Recodeing-chan" title="Hide companion" ${desktop?"hidden":""}>×</button></div></div>
      <div class="chan-stage" data-pose="offline">
        <div class="chan-bubble" role="status" aria-live="polite">Session unavailable</div>
        <button class="chan-pet" type="button" aria-label="Give Recodeing-chan a headpat">
          <svg viewBox="0 0 240 225" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
              <linearGradient id="chan-hair" x1="0" x2=".75" y1="0" y2="1"><stop stop-color="#555161"/><stop offset=".46" stop-color="#33303e"/><stop offset="1" stop-color="#1c1b25"/></linearGradient>
              <linearGradient id="chan-skin" x1="0" x2="0" y1="0" y2="1"><stop stop-color="#fff3e6"/><stop offset="1" stop-color="#f3cbbb"/></linearGradient>
              <linearGradient id="chan-coat" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#444650"/><stop offset="1" stop-color="#171923"/></linearGradient>
              <linearGradient id="chan-ear" x1="0" x2="1" y1="0" y2="1"><stop stop-color="#616670"/><stop offset="1" stop-color="#20232d"/></linearGradient>
            </defs>
            <ellipse class="chan-shadow" cx="120" cy="211" rx="65" ry="8" fill="#0c0e15" opacity=".32"/>
            <g class="chan-body">
              <path d="M95 184 Q90 196 92 205 Q104 214 115 205 L117 189 M123 189 L125 205 Q136 214 148 205 Q150 196 145 184" fill="#282a38" stroke="#171925" stroke-width="2.6" stroke-linejoin="round"/>
              <path d="M96 137 Q82 142 75 160 L78 183 Q91 194 120 193 Q150 194 162 183 L165 160 Q158 142 144 137Z" fill="url(#chan-coat)" stroke="#161925" stroke-width="2.7"/>
              <path d="M109 137 L120 150 L131 137 L139 144 L132 183 H108 L101 144Z" fill="#e7e5e6" stroke="#262833" stroke-width="2"/>
              <path d="M101 143 L111 157 L104 163 M139 143 L129 157 L136 163 M120 151 V187" fill="none" stroke="#646573" stroke-width="1.5" stroke-linecap="round"/>
              <rect x="137" y="165" width="13" height="8" rx="2" fill="#e68788"/><circle cx="141" cy="169" r="1.5" fill="#252733"/><circle cx="146" cy="169" r="1.5" fill="#252733"/>
              <g class="chan-arm-left"><path d="M83 148 Q69 152 64 169 Q64 177 75 179 L91 165" fill="url(#chan-coat)" stroke="#191a24" stroke-width="2.7" stroke-linecap="round"/><ellipse cx="76" cy="176" rx="8" ry="7" fill="url(#chan-skin)" stroke="#be9d97" stroke-width="1.5"/></g>
              <g class="chan-arm-right"><path d="M157 148 Q171 152 176 169 Q176 177 165 179 L149 165" fill="url(#chan-coat)" stroke="#191a24" stroke-width="2.7" stroke-linecap="round"/><ellipse cx="164" cy="176" rx="8" ry="7" fill="url(#chan-skin)" stroke="#be9d97" stroke-width="1.5"/></g>
              <g class="chan-head">
                <path d="M64 78 Q52 103 56 131 Q58 149 79 151 L89 135 H151 L161 151 Q182 149 184 131 Q188 105 176 78Z" fill="url(#chan-hair)" stroke="#1a1824" stroke-width="2.8"/>
                <path d="M74 64 Q92 41 120 42 Q155 41 171 70 L169 106 Q170 132 148 143 Q120 155 92 143 Q70 132 71 106Z" fill="url(#chan-skin)" stroke="#342b35" stroke-width="2.5"/>
                <path d="M62 91 Q54 66 72 45 Q90 23 120 24 Q153 23 172 46 Q187 65 179 94 L168 107 L162 80 Q150 78 141 58 Q140 78 129 89 Q121 73 120 63 Q114 83 99 91 L99 73 Q87 88 73 93 L72 108Z" fill="url(#chan-hair)" stroke="#1a1824" stroke-width="2.7" stroke-linejoin="round"/>
                <path d="M75 61 Q88 40 117 36 M126 36 Q149 39 161 56" fill="none" stroke="#8c8293" stroke-opacity=".45" stroke-width="3" stroke-linecap="round"/>
                <path d="M60 96 V76 Q60 26 120 20 Q180 26 180 76 V96" fill="none" stroke="#171923" stroke-width="10" stroke-linecap="round"/>
                <path d="M61 71 Q66 29 120 27 Q174 29 179 71" fill="none" stroke="#777985" stroke-width="3" stroke-linecap="round"/>
                <rect x="51" y="82" width="25" height="39" rx="11" fill="url(#chan-ear)" stroke="#141720" stroke-width="2.7"/>
                <rect x="164" y="82" width="25" height="39" rx="11" fill="url(#chan-ear)" stroke="#141720" stroke-width="2.7"/>
                <path d="M59 91 V111 M181 91 V111" stroke="#a1f2ce" stroke-width="3.5" stroke-linecap="round"/>
                <path d="M176 120 Q175 135 155 135" fill="none" stroke="#282b36" stroke-width="4" stroke-linecap="round"/><rect x="150" y="131" width="11" height="7" rx="3.5" fill="#383b46"/>
                <g class="chan-open-eyes"><path d="M84 103 Q93 96 102 103 M138 103 Q147 96 156 103" fill="none" stroke="#342a36" stroke-width="2.8" stroke-linecap="round"/><ellipse cx="94" cy="110" rx="8" ry="10" fill="#326c64"/><ellipse cx="146" cy="110" rx="8" ry="10" fill="#326c64"/><ellipse cx="94" cy="108" rx="4.8" ry="7" fill="#203b40"/><ellipse cx="146" cy="108" rx="4.8" ry="7" fill="#203b40"/><circle cx="91.5" cy="105" r="2.5" fill="#fff"/><circle cx="143.5" cy="105" r="2.5" fill="#fff"/></g>
                <g class="chan-closed-eyes"><path d="M85 112 Q94 101 103 112 M137 112 Q146 101 155 112" fill="none" stroke="#342a36" stroke-width="3" stroke-linecap="round"/></g>
                <g class="chan-sad-eyes"><path d="M85 109 L103 114 M137 114 L155 109" stroke="#342a36" stroke-width="3" stroke-linecap="round"/></g>
                <ellipse cx="83" cy="122" rx="7" ry="3.6" fill="#ee9eaa" opacity=".68"/><ellipse cx="157" cy="122" rx="7" ry="3.6" fill="#ee9eaa" opacity=".68"/>
                <path class="chan-mouth" d="M115 127 Q120 132 125 127" stroke="#74474f" stroke-width="2" fill="none" stroke-linecap="round"/>
                <path class="chan-frown" d="M115 131 Q120 125 125 131" stroke="#74474f" stroke-width="2" fill="none" stroke-linecap="round"/>
                <path d="M152 57 L161 63 M155 53 L164 59" stroke="#a1f2ce" stroke-width="2.6" stroke-linecap="round"/>
              </g>
              <g class="chan-prop chan-laptop"><path d="M84 167 H156 L161 196 H79Z" fill="#c6c8cc" stroke="#292d38" stroke-width="2.7" stroke-linejoin="round"/><path d="M77 196 H163 L158 201 H82Z" fill="#838895" stroke="#292d38" stroke-width="2"/><circle cx="120" cy="182" r="5" fill="none" stroke="#53645f" stroke-width="2"/><circle cx="120" cy="182" r="1.8" fill="#53645f"/></g>
              <g class="chan-prop chan-book"><path d="M120 173 Q104 161 85 167 L87 193 Q108 191 120 200 Q132 191 153 193 L155 167 Q136 161 120 173Z" fill="#efe4d3" stroke="#373341" stroke-width="2.4"/><path d="M120 174 V199 M92 175 L111 179 M92 181 L111 185 M129 179 L148 175 M129 185 L148 181" stroke="#aa9695" stroke-width="1.6" fill="none"/></g>
              <g class="chan-prop chan-cup"><rect x="103" y="170" width="28" height="26" rx="7" fill="#ece2d5" stroke="#373341" stroke-width="2.4"/><path d="M131 175 Q144 173 141 183 Q139 190 131 187" fill="none" stroke="#ece2d5" stroke-width="4"/><path class="chan-steam" d="M111 167 Q104 159 112 152 M122 166 Q115 158 123 151" stroke="#d7e6e3" stroke-width="2" fill="none" stroke-linecap="round"/></g>
            </g>
            <g class="chan-effect chan-hearts" fill="#ef99ab"><path d="M42 71 C29 62 32 50 41 54 C48 46 58 53 54 61Z"/><path d="M191 43 C180 34 183 26 190 29 C196 22 204 28 201 35Z"/></g>
            <g class="chan-effect chan-sparkles" fill="#a1f2ce"><path d="M39 77 L43 65 L47 77 L59 81 L47 85 L43 97 L39 85 L27 81Z"/><path d="M193 46 L196 36 L199 46 L209 49 L199 52 L196 62 L193 52 L183 49Z"/></g>
            <g class="chan-effect chan-thought" fill="#bbadf5"><circle cx="194" cy="64" r="3"/><circle cx="205" cy="56" r="4"/><circle cx="220" cy="48" r="5"/></g>
            <g class="chan-effect chan-error" fill="#f0a1a5"><path d="M196 49 L202 49 L201 65 L197 65Z"/><circle cx="199" cy="71" r="3"/></g>
            <g class="chan-effect chan-zzz" fill="#c7b6f4"><path d="M184 62 H195 L185 73 H196 M201 42 H214 L202 55 H215" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/></g>
          </svg>
        </button>
      </div>
      <div class="chan-meters"><div><span>CONTEXT</span><b class="chan-context">—</b></div><div><span>TAKE COST</span><b class="chan-cost">—</b></div><div class="chan-track"><progress class="chan-progress" max="100" value="0" hidden aria-label="Context used"></progress></div></div>`;
    const stage=host.querySelector(".chan-stage"), bubble=host.querySelector(".chan-bubble"), context=host.querySelector(".chan-context"), cost=host.querySelector(".chan-cost"), progress=host.querySelector(".chan-progress"), float=host.querySelector(".chan-float");
    let current=clean(null), petUntil=0, timer=0;
    function paint() {
      const pose=Date.now()<petUntil?"pet":current.pose;
      stage.dataset.pose=pose;
      if(bubble.textContent!==LABELS[pose])bubble.textContent=LABELS[pose];
      const known=current.used!==null&&current.window!==null&&current.window>0;
      context.textContent=known?Math.round(current.used/current.window*100)+"%":current.used!==null?current.used.toLocaleString():"—";
      progress.hidden=!known;
      if(known)progress.value=Math.min(100,current.used/current.window*100);
      cost.textContent=current.cost===null?"—":"$"+current.cost.toFixed(4);
    }
    host.querySelector(".chan-pet").addEventListener("click",()=>{petUntil=Date.now()+1350;paint();clearTimeout(timer);timer=setTimeout(paint,1400);});
    host.querySelector(".chan-close").addEventListener("click",()=>onClose?.());
    if(onFloat){float.hidden=false;float.addEventListener("click",onFloat);}
    paint();
    return {update(v){const next=clean(v);if(["waiting","error","stopped","offline"].includes(next.pose)&&next.pose!==current.pose)petUntil=0;current=next;paint();},destroy(){clearTimeout(timer);host.remove();}};
  }
  function boot() {
    const desktopHost=document.getElementById("chan-desktop-root");
    if(desktopHost){const view=mount(desktopHost,{desktop:true});globalThis.RecodeChanDesktop={update:v=>view.update(v)};return;}
    const trigger=document.getElementById("chan-trigger");
    if(!trigger)return;
    let state=fresh(Date.now()),view=null,timer=null,desktop=false,last="";
    function bridge(action,fields={}){try{window.webkit?.messageHandlers?.recodeWindow?.postMessage({action,...fields});}catch{/* The native window is optional. */}}
    function publish(){
      const v=snapshot(state,Date.now()), key=JSON.stringify(v);
      if(key===last)return;
      last=key;view?.update(v);
      if(desktop)bridge("chanUpdate",{snapshot:v});
    }
    function close(){
      if(desktop)bridge("chanClose");desktop=false;view?.destroy();view=null;clearInterval(timer);timer=null;
      trigger.setAttribute("aria-pressed","false");last="";
    }
    function open(initialLabel){
      if(view){close();return;}
      const host=document.createElement("aside");host.setAttribute("aria-label","Recodeing-chan companion");document.body.append(host);
      reset(state,Date.now());status(state,initialLabel,Date.now());
      view=mount(host,{onClose:close,onFloat:window.webkit?.messageHandlers?.recodeWindow?()=>{
        desktop=!desktop;
        if(desktop)bridge("chanOpen",{snapshot:snapshot(state,Date.now())});else bridge("chanClose");
      }:undefined});
      trigger.setAttribute("aria-pressed","true");last="";publish();timer=setInterval(publish,1000);
    }
    globalThis.RecodeChan={open,observe(e){if(view){observe(state,e,Date.now());publish();}},status(label){if(view){status(state,label,Date.now());publish();}},desktopClosed(){desktop=false;}};
  }
  return {fresh,observe,status,snapshot,clean,boot};
})();
if(typeof module==='object'&&module.exports)module.exports=api;
else api.boot();
})();

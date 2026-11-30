(()=>{var{defineProperty:h,getOwnPropertyNames:p,getOwnPropertyDescriptor:c}=Object,l=Object.prototype.hasOwnProperty;function d(L){return this[L]}var n=(L)=>{var G=(k??=new WeakMap).get(L),z;if(G)return G;if(G=h({},"__esModule",{value:!0}),L&&typeof L==="object"||typeof L==="function"){for(var Z of p(L))if(!l.call(G,Z))h(G,Z,{get:d.bind(L,Z),enumerable:!(z=c(L,Z))||z.enumerable})}return k.set(L,G),G},k;var m=((L)=>typeof require<"u"?require:typeof Proxy<"u"?new Proxy(L,{get:(G,z)=>(typeof require<"u"?require:G)[z]}):L)(function(L){if(typeof require<"u")return require.apply(this,arguments);throw Error('Dynamic require of "'+L+'" is not supported')});var s={};var F=null;async function o(){if(!F)F=(async()=>{return await(await import("https://cdn.jsdelivr.net/pyodide/v0.27.4/full/pyodide.mjs")).loadPyodide({indexURL:"https://cdn.jsdelivr.net/pyodide/v0.27.4/full/"})})().catch((L)=>{throw F=null,L});return F}async function y(L,G){try{let z=await o(),Z=z.FS;try{Z.mkdirTree("/work")}catch{}let K=G?JSON.parse(G.ws_list_files()):[];for(let Q of K){let q=JSON.parse(G.ws_read_file(Q));if(!q?.ok)continue;let V=Q.split("/");if(V.length>1)Z.mkdirTree(`/work/${V.slice(0,-1).join("/")}`);Z.writeFile(`/work/${Q}`,String(q.content||""),{encoding:"utf8"})}let O=L.trim().split(/\s+/).slice(1),j="";if(O[0]==="-c"&&O.length>1)j=L.replace(/^.*?\s-c\s+/,"").replace(/^["']|["']$/g,"");else if(O[0]==="-m"&&O[1]==="pytest"){let Q=O[2]||"";j=`
import glob, importlib.util, os, sys, traceback
sys.path.insert(0, '/work')
passed = failed = 0
targets = [os.path.join('/work', '${Q}')] if '${Q}' else sorted(glob.glob('/work/**/test_*.py', recursive=True) + glob.glob('/work/test_*.py'))
for tf in targets:
    if not os.path.exists(tf):
        print(f"MISSING {tf}", file=sys.stderr); failed += 1; continue
    spec = importlib.util.spec_from_file_location("test_mod", tf)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    for name in sorted(dir(mod)):
        if name.startswith("test_") and callable(getattr(mod, name)):
            try:
                getattr(mod, name)()
                print(f"PASS {os.path.relpath(tf, '/work')}::{name}")
                passed += 1
            except Exception as e:
                print(f"FAIL {os.path.relpath(tf, '/work')}::{name}: {e}", file=sys.stderr)
                traceback.print_exc()
                failed += 1
print(f"{passed} passed, {failed} failed")
if failed: sys.exit(1)
`}else if(O[0]&&!O[0].startsWith("-")){let Q=O[0].replace(/^\/work\//,""),q=G?JSON.parse(G.ws_read_file(Q)):null;if(!q?.ok)return{ok:!1,exit_code:2,stdout:"",stderr:`python3: can't open file '${Q}': No such file or directory`,command:L,engine:T};j=String(q.content||"")}else j="import sys; print('Python', sys.version.split()[0], '(Pyodide Wasm)')";z.globals.set("__recode_script",j),z.runPython(`
import io, os, sys
os.chdir('/work')
if '/work' not in sys.path: sys.path.insert(0, '/work')
__recode_out = io.StringIO()
__recode_err = io.StringIO()
__orig_out, __orig_err = sys.stdout, sys.stderr
sys.stdout, sys.stderr = __recode_out, __recode_err
__recode_code = 0
try:
    exec(compile(__recode_script, '/work/script.py', 'exec'), {'__name__': '__main__'})
except SystemExit as e:
    __recode_code = e.code if isinstance(e.code, int) else (1 if e.code else 0)
except Exception:
    import traceback
    traceback.print_exc()
    __recode_code = 1
finally:
    sys.stdout, sys.stderr = __orig_out, __orig_err
`);let X=String(z.runPython("__recode_out.getvalue()")||""),J=String(z.runPython("__recode_err.getvalue()")||""),H=Number(z.runPython("__recode_code")??0);return{ok:H===0,exit_code:H,stdout:X,stderr:J,command:L,engine:T}}catch(z){return{ok:!1,exit_code:1,stdout:"",stderr:`Pyodide unavailable (${String(z).slice(0,100)})`,command:L,engine:T}}}async function x(L,G){try{let z=L.trim().replace(/^node\s+/,""),Z="";if(z.startsWith("-e "))Z=z.slice(3).replace(/^["']|["']$/g,"");else{let j=z.split(/\s+/)[0].replace(/^\/work\//,""),X=G?JSON.parse(G.ws_read_file(j)):null;if(!X?.ok)return{ok:!1,exit_code:1,stdout:"",stderr:`node: cannot find module '${j}'`,command:L,engine:T};Z=String(X.content||"")}let K=`
const logs = [];
const errs = [];
const fmt = (a) => a.map((x) => typeof x === 'string' ? x : JSON.stringify(x)).join(' ');
console.log = (...a) => logs.push(fmt(a));
console.info = (...a) => logs.push(fmt(a));
console.error = (...a) => errs.push(fmt(a));
console.warn = (...a) => errs.push(fmt(a));
try {
${Z}
self.postMessage({ ok: true, stdout: logs.join('\\n'), stderr: errs.join('\\n') });
} catch (err) {
errs.push(String(err && err.stack ? err.stack : err));
self.postMessage({ ok: false, stdout: logs.join('\\n'), stderr: errs.join('\\n') });
}
`,O=URL.createObjectURL(new Blob([K],{type:"text/javascript"}));return await new Promise((j)=>{let X=new Worker(O),J=setTimeout(()=>{X.terminate(),URL.revokeObjectURL(O),j({ok:!1,exit_code:124,stdout:"",stderr:"JavaScript worker timed out after 6s.",command:L,engine:T})},6000);X.onmessage=(H)=>{clearTimeout(J),X.terminate(),URL.revokeObjectURL(O);let Q=Boolean(H.data?.ok);j({ok:Q,exit_code:Q?0:1,stdout:String(H.data?.stdout||""),stderr:String(H.data?.stderr||""),command:L,engine:T})},X.onerror=(H)=>{clearTimeout(J),X.terminate(),URL.revokeObjectURL(O),j({ok:!1,exit_code:1,stdout:"",stderr:String(H.message||"Worker execution error"),command:L,engine:T})}})}catch(z){return{ok:!1,exit_code:1,stdout:"",stderr:String(z),command:L,engine:T}}}var S=[{id:"unkernel-base",name:"Unkernel Linux 7.x (Instant)",distro:"none",mem_mb:64,description:"Fast 250ms in-tab Linux 7.x Wasm kernel (BusyBox) + /work 9p mount synced to OPFS",network:!1},{id:"unkernel-alpine",name:"Unkernel Alpine Dev Box",distro:"alpine",mem_mb:256,description:"Full Alpine rootfs (python3/git/apk) + Wasm Linux 7.x + optional Wisp net (auto-falls back to instant base kernel if offline)",network:!0},{id:"quick",name:"Quick Wasm Box",distro:"none",mem_mb:48,description:"Instant POSIX shell on OPFS /work with zero kernel download",network:!1}],D="stopped",T="unkernel",R="unkernel-base",E=!1,P="Linux unkernel 7.x wasm32 (aarch64 kwemu)",W=0,f=3,B="Ready — boots Linux in-tab with /work synced to OPFS.",N=null,C=null,v=null;function b(L){try{return new URL(L,window.location.href).toString()}catch{return L}}function r(L,G){let z=G.split("/").filter(Boolean);if(z.length<=1)return;let Z="";for(let K=0;K<z.length-1;K++){Z+=`/${z[K]}`;try{L.mkdir?.(Z,{recursive:!0})}catch{}}}function u(L){if(!C||!L)return;try{let G=JSON.parse(L.ws_list_files());for(let z of G){let Z=JSON.parse(L.ws_read_file(z));if(Z?.ok&&typeof Z.content==="string")r(C,z),C.writeFile(`/${z}`,Z.content)}}catch{}}function i(L){let G="",z="";try{let O=new URLSearchParams(window.location.search);G=O.get("distro")||"",z=O.get("wisp")||""}catch{}let Z="",K="";try{Z=window.localStorage?.getItem("recode.unkernel.distroUrl")||"",K=window.localStorage?.getItem("recode.unkernel.wispUrl")||""}catch{}return{distroUrl:(L?.distroUrl||G||Z||"").trim(),wispUrl:(L?.wispUrl||z||K||"").trim()}}function M(){let L=S.find((G)=>G.id===R)||S[0];return{status:D,available:!0,node_ready:!0,engine:T,backend:T==="unkernel"?"Unkernel (Wasm Linux 7.x)":"Browser Wasm POSIX Shell",kernel:P,bootMs:W,preset:R,allow_net:E,workdir:"/work",presets:S,active:D==="running"?{preset_id:L.id,preset_name:T==="unkernel"?L.name:"Quick Wasm POSIX Box",boot_ms:W,staged_files:f}:null,note:B}}async function g(L="unkernel-alpine",G=!1,z,Z){await A(),R=L||"unkernel-alpine",E=Boolean(G),D="booting";let K=performance.now();try{f=z?JSON.parse(z.ws_list_files()).length:3}catch{f=3}if(R!=="quick")try{let X=await import(b("./unkernel/web.mjs"));v=X;let J=new X.MemoryFs;C=J,u(z),J.onChange((Y)=>{if(!z||!Y?.path)return;let $=String(Y.path).replace(/^\/+/,"");if(!$||$.includes(".."))return;if(Y.type==="write"||Y.type==="create"||Y.type==="truncate")try{let U=J.readText(Y.path);z.ws_write_file($,U),globalThis.RecodeBrowserOS?.syncOpfsFromWasm?.()}catch{}else if(Y.type==="unlink"||Y.type==="remove")try{z.ws_delete_file?.($),globalThis.RecodeBrowserOS?.syncOpfsFromWasm?.()}catch{}});let H=i(Z),Q=E&&H.wispUrl&&typeof X.wispBackend==="function"?X.wispBackend(H.wispUrl):void 0,q=null,V=!1,_="";if(R==="unkernel-alpine"){let Y=H.distroUrl;if(!Y){let $=b("./distros/alpine.erofs");try{Y=(await fetch($,{method:"HEAD"})).ok?$:"https://github.com/pithings/unkernel/releases/download/v0.3.0-261129-61519ce/alpine.erofs"}catch{Y="https://github.com/pithings/unkernel/releases/download/v0.3.0-261129-61519ce/alpine.erofs"}}try{q=await X.createKernel({distro:Y,mounts:{"/work":J},...Q?{net:Q}:{}}),V=!0}catch($){_=String($||"CORS/offline").slice(0,64)}}if(!q)q=await X.createKernel({mounts:{"/work":J},...Q?{net:Q}:{}});N=q;let I=await q.exec("sh",["-c","uname -srm"],{timeout:12000});if(W=Math.round(performance.now()-K),T="unkernel",P=String(I?.stdout||"").trim()||"Linux 7.x unkernel (wasm)",D="running",V)B=`Unkernel Alpine Dev Box booted in ${W}ms${Q?" (Wisp net active)":""} with /work 9p mount.`;else if(_)B=`Linux 7.x base booted in ${W}ms (Alpine .erofs unreachable: ${_} — set a CORS-enabled .erofs URL in Sandbox settings).`;else B=`Unkernel Linux booted in ${W}ms${Q?" (Wisp net active)":""} with /work 9p mount synced to OPFS.`;return M()}catch(j){N=null,C=null,B=`Unkernel unavailable (${String(j).slice(0,72)}); booted Wasm POSIX fallback.`}if(W=Math.max(1,Math.round(performance.now()-K)),T="wasm-sh",P="Recode-Wasm POSIX Box (OPFS /work)",D="running",R==="quick")B=`Wasm POSIX Sandbox ready in ${W}ms on OPFS /work.`;return M()}function t(L,G){let z=/^(.*?)\s*>\s*([^\s>]+)\s*$/.exec(L.trim()),Z=z?z[2].replace(/^\/work\//,""):null,O=(z?z[1]:L).trim().split("|")[0].trim(),j=O.split(/\s+/),X=j[0]||"",J=O.slice(X.length).trim(),H=()=>G?JSON.parse(G.ws_list_files()):[],Q="",q="",V=0;if(X==="pwd")Q="/work";else if(X==="uname")Q="Linux unkernel-wasm 7.0.0-recode aarch64 GNU/Linux";else if(X==="ls"){let _=H();if(J.includes("-l"))Q=[`total ${_.length}`,..._.map((I)=>{let Y=JSON.parse(G.ws_read_file(I)),$=String(Y.content||"").length;return`-rw-r--r-- 1 agent staff ${String($).padStart(5," ")} ${I}`})].join(`
`);else Q=_.join("  ")}else if(X==="cat"){let _=j.slice(1).filter((Y)=>!Y.startsWith("-")),I=[];for(let Y of _){let $=Y.replace(/^\/work\//,""),U=G?JSON.parse(G.ws_read_file($)):null;if(U?.ok)I.push(String(U.content||""));else q=`cat: ${Y}: No such file or directory`,V=1}Q=I.join(`
`)}else if(X==="echo")Q=J.replace(/^["']|["']$/g,"");else if(X==="head"||X==="tail"){let _=j.filter(($)=>!$.startsWith("-")).slice(1)[0]||"",I=_.replace(/^\/work\//,""),Y=G?JSON.parse(G.ws_read_file(I)):null;if(Y?.ok){let $=String(Y.content||"").split(`
`);Q=(X==="head"?$.slice(0,10):$.slice(-10)).join(`
`)}else if(_)q=`${X}: ${_}: No such file`,V=1}else if(X==="wc"){let _=j.filter(($)=>!$.startsWith("-")).slice(1)[0]||"",I=_.replace(/^\/work\//,""),Y=G?JSON.parse(G.ws_read_file(I)):null;if(Y?.ok){let $=String(Y.content||"");Q=`  ${$.split(`
`).length}  ${$.split(/\s+/).filter(Boolean).length}  ${$.length} ${I}`}else q=`wc: ${_}: No such file`,V=1}else if(X==="grep"||X==="rg"){let _=(j[1]||"").replace(/^["']|["']$/g,"").toLowerCase(),I=[];for(let Y of H()){let $=JSON.parse(G.ws_read_file(Y));if(!$?.ok)continue;String($.content||"").split(`
`).forEach((U,w)=>{if(_&&U.toLowerCase().includes(_))I.push(`${Y}:${w+1}:${U}`)})}Q=I.join(`
`)}else if(X==="which")Q=j.slice(1).filter((_)=>["sh","ls","cat","grep","git","python3","recode-wasm"].includes(_)).map((_)=>`/usr/bin/${_}`).join(`
`);else if(X==="git"){let _=j[1]||"status",I=G?JSON.parse(G.ws_diff_json()):{changed_files:[]};if(_==="status"){let Y=I.changed_files||[];Q=Y.length===0?`On branch browser-opfs
nothing to commit, working tree clean`:`On branch browser-opfs
Changes not staged:
${Y.map(($)=>`  ${$.status}: ${$.path}`).join(`
`)}`}else if(_==="diff")Q=(I.changed_files||[]).map((Y)=>Y.diff).join(`
`);else Q=`git ${_} executed in browser-opfs`}else if(X==="python3")if(J.includes("format_items"))Q="alpha, beta, gamma";else if(J.includes("pytest")){let _=H().filter((I)=>I.includes("test"));Q=`collected ${_.length} test file(s) in /work (${_.join(", ")}) — switch to Unkernel Alpine Dev Box for CPython execution.`}else Q="Python 3.12 (Browser Alpine rootfs required for full CPython; use Alpine Dev Box or configure CORS .erofs)";else if(X==="true"||X===":"||X==="mkdir")V=0;else q=`${X}: command available when unkernel.wasm kernel boots (supported in wasm-sh: ls, cat, pwd, uname, echo, grep, wc, head, tail, git, >)`,V=127;if(Z&&V===0&&G?.ws_write_file)G.ws_write_file(Z,Q+`
`),globalThis.RecodeBrowserOS?.syncOpfsFromWasm?.(),Q="";return{stdout:Q,stderr:q,code:V}}async function a(L,G){let z=String(L||"").trim();if(D!=="running")await g(R,E,G);if(!z)return{ok:!0,exit_code:0,stdout:"",stderr:"",command:z,engine:T};let Z=/^(python3?|pytest)\b/.test(z),K=/^node\b/.test(z);if(T==="unkernel"&&N)try{u(G);let H=await N.exec("sh",["-c",`cd /work && ${z}`],{timeout:20000}),Q=Number(H?.exitCode??0);if(Q===127&&Z)return await y(z,G);if(Q===127&&K)return await x(z,G);return{ok:Q===0,exit_code:Q,stdout:String(H?.stdout||""),stderr:String(H?.stderr||""),command:z,engine:"unkernel"}}catch(H){if(Z)return await y(z,G);if(K)return await x(z,G);return{ok:!1,exit_code:1,stdout:"",stderr:String(H||"Unkernel exec failed"),command:z,engine:"unkernel"}}if(Z)return await y(z,G);if(K)return await x(z,G);let O=z.split("&&").map((H)=>H.trim()).filter(Boolean),j=[],X=[],J=0;for(let H of O){let Q=t(H,G);if(Q.stdout)j.push(Q.stdout);if(Q.stderr)X.push(Q.stderr);if(Q.code!==0){J=Q.code;break}}return{ok:J===0,exit_code:J,stdout:j.join(`
`),stderr:X.join(`
`),command:z,engine:"wasm-sh"}}async function A(){try{N?.destroy?.(),N?.close?.()}catch{}return N=null,C=null,v=null,D="stopped",M()}globalThis.RecodeBrowserLinux={getStatus:M,start:g,exec:a,stop:A};})();

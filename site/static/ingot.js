const VS = `attribute vec2 a;void main(){gl_Position=vec4(a,0.0,1.0);}`;

const FS = `
precision highp float;
uniform vec2 R;
uniform vec2 VO;
uniform float T;
uniform float C;
uniform vec3 CP;
uniform vec3 CF;
uniform vec3 CR;
uniform vec3 CU;
uniform float FL;
uniform sampler2D S;
uniform vec3 BG;
uniform float BGL;
uniform float STEPS;
uniform float OCT;

const vec3 BH = vec3(1.5, 0.31, 0.54);
const float TAPER = 0.86;
const float RB = 0.12;
const vec3 CC = vec3(1.78, 0.31, 0.0);
const vec3 CH = vec3(0.34, 0.118, 0.3);

float h21(vec2 p){p=fract(p*vec2(123.34,456.21));p+=dot(p,p+45.32);return fract(p.x*p.y);}
float vn(vec2 p){vec2 i=floor(p),f=fract(p);vec2 u=f*f*(3.0-2.0*f);
return mix(mix(h21(i),h21(i+vec2(1,0)),u.x),mix(h21(i+vec2(0,1)),h21(i+vec2(1,1)),u.x),u.y);}
float fbm(vec2 p){float s=0.0,a=0.5;for(int i=0;i<5;i++){if(float(i)>=OCT)break;s+=a*vn(p);p=mat2(1.6,1.2,-1.2,1.6)*p;a*=0.5;}return s;}

float sdBox(vec3 p,vec3 b){vec3 q=abs(p)-b;return length(max(q,0.0))+min(max(q.x,max(q.y,q.z)),0.0);}
float sdRBox(vec3 p,vec3 b,float r){vec3 q=abs(p)-b+r;return length(max(q,0.0))+min(max(q.x,max(q.y,q.z)),0.0)-r;}

float body(vec3 p){
  vec3 q=p-vec3(0.0,BH.y,0.0);
  float f=clamp((q.y+BH.y)/(2.0*BH.y),0.0,1.0);
  float s=mix(1.0,TAPER,f);
  return sdRBox(vec3(q.x/s,q.y,q.z/s),BH,RB)*TAPER;
}

vec2 conn(vec3 p){
  vec3 q=p-CC;
  float outer=sdRBox(q,CH,0.022);
  float inner=sdBox(q-vec3(0.05,0.0,0.0),CH-vec3(0.0,0.017,0.017));
  float shell=max(outer,-inner);
  vec3 h=q-vec3(0.09,CH.y,0.0);h.z=abs(h.z)-0.12;
  shell=max(shell,-sdBox(h,vec3(0.055,0.05,0.05)));
  vec2 r=vec2(shell,2.0);
  float tongue=sdBox(q-vec3(0.0,-0.052,0.0),vec3(CH.x-0.01,0.05,CH.z-0.03));
  if(tongue<r.x)r=vec2(tongue,3.0);
  vec3 g=q-vec3(0.16,0.0,0.0);g.z=abs(g.z);g.z=abs(g.z-0.12)-0.06;
  float pins=sdBox(g,vec3(0.13,0.004,0.024));
  if(pins<r.x)r=vec2(pins,4.0);
  return r;
}

vec2 map(vec3 p){
  vec2 r=vec2(body(p),1.0);
  vec2 c=conn(p);
  if(c.x<r.x)r=c;
  return r;
}

float sdf(vec3 p){return min(body(p),conn(p).x);}

vec3 nrm(vec3 p){
  vec2 e=vec2(0.0012,-0.0012);
  return normalize(e.xyy*sdf(p+e.xyy)+e.yyx*sdf(p+e.yyx)+e.yxy*sdf(p+e.yxy)+e.xxx*sdf(p+e.xxx));
}

vec2 boxHit(vec3 ro,vec3 rd,vec3 lo,vec3 hi){
  vec3 inv=1.0/rd;
  vec3 a=(lo-ro)*inv,b=(hi-ro)*inv;
  vec3 mn=min(a,b),mx=max(a,b);
  return vec2(max(max(mn.x,mn.y),mn.z),min(min(mx.x,mx.y),mx.z));
}

float heatAt(vec3 p,float mat){
  float u=clamp((BH.x-p.x)/(2.0*BH.x),0.0,1.0);
  float side=1.0-clamp(abs(p.z)/BH.z,0.0,1.0);
  float k=mat>1.5?0.0:clamp(0.2+0.62*u+0.18*side,0.0,1.0);
  float h=1.0-smoothstep(0.62*k-0.06,0.62*k+0.34,C);
  return mat>1.5?h*0.8:h;
}

vec3 planck(float t){
  vec3 l=vec3(0.61,0.55,0.465);
  vec3 b=1.0/(pow(l,vec3(5.0))*(exp(14388.0/(l*t))-1.0));
  float ref=1.0/(pow(0.61,5.0)*(exp(14388.0/(0.61*1500.0))-1.0));
  return b/ref;
}

vec3 glow(float h){
  float t=mix(560.0,1340.0,h);
  vec3 b=planck(t);
  float lum=b.r;
  vec3 chroma=b/max(lum,1e-6);
  return chroma*pow(lum,0.3)*smoothstep(0.02,0.18,h);
}

vec3 env(vec3 d,float rough){
  float w=0.05+rough*0.55;
  vec3 c=vec3(0.03)+vec3(0.2,0.2,0.21)*smoothstep(-0.05,0.95,d.y)+vec3(0.2,0.2,0.21)*smoothstep(0.42,0.0,abs(d.y-0.06));
  vec3 ka=normalize(vec3(-0.55,0.62,0.55));
  c+=vec3(2.3,2.28,2.2)*smoothstep(cos(0.46+w),cos(0.3),dot(d,ka));
  vec3 kb=normalize(vec3(0.25,0.22,-1.0));
  c+=vec3(0.7,0.7,0.72)*smoothstep(cos(1.0+w),cos(0.45),dot(d,kb));
  vec3 kc=normalize(vec3(0.85,0.3,0.42));
  c+=vec3(1.0,1.02,1.08)*smoothstep(cos(0.26+w),cos(0.1),dot(d,kc))*smoothstep(-0.05,0.1,d.y);
  vec3 kd=normalize(vec3(-0.2,1.0,-0.25));
  c+=vec3(0.9)*smoothstep(cos(0.38+w),cos(0.2),dot(d,kd));
  c=mix(c,vec3(0.045,0.045,0.043)+vec3(0.24,0.24,0.235)*smoothstep(-0.55,0.0,d.y),smoothstep(0.03,-0.1,d.y));
  return c;
}

float shadow(vec3 ro,vec3 rd){
  float res=1.0,t=0.02;
  for(int i=0;i<28;i++){
    float h=sdf(ro+rd*t);
    res=min(res,9.0*h/t);
    t+=clamp(h,0.03,0.4);
    if(res<0.002||t>6.0)break;
  }
  return clamp(res,0.0,1.0);
}

vec3 aces(vec3 x){return clamp((x*(2.51*x+0.03))/(x*(2.43*x+0.59)+0.14),0.0,1.0);}

void main(){
  vec2 frag=gl_FragCoord.xy;
  vec2 uv=(frag-0.5*R)/R.y+VO;
  vec3 rd=normalize(CF*FL+CR*uv.x+CU*uv.y);
  vec3 rd0=rd;
  vec3 ro=CP;
  float hz=pow(1.0-clamp(C,0.0,1.0),1.4);
  vec3 add=vec3(0.0);
  if(hz>0.01){
    vec2 hb=boxHit(ro,rd,vec3(-1.5,0.72,-0.5),vec3(1.5,3.8,0.5));
    if(hb.x<hb.y&&hb.y>0.0){
      float L=hb.y-max(hb.x,0.0);
      vec3 pm=ro+rd*(max(hb.x,0.0)+0.5*L);
      float fall=smoothstep(3.8,0.75,pm.y)*smoothstep(0.72,1.1,pm.y);
      vec2 q=vec2(pm.x*2.6+pm.z,pm.y*2.0-T*1.5);
      vec2 n=vec2(vn(q),vn(q+vec2(7.3,3.1)))-0.5;
      rd=normalize(rd+(CR*n.x+CU*n.y*0.5)*hz*0.01*L*fall);
      float w=fbm(vec2(pm.x*1.4+sin(pm.y*1.3+T*0.4)*0.35,pm.y*1.1-T*0.55));
      float wisp=smoothstep(0.48,0.86,w)*fall*smoothstep(0.55,1.1,pm.y);
      vec3 tint=mix(vec3(1.0,0.5,0.2),vec3(0.3,0.28,0.27),smoothstep(0.9,2.8,pm.y));
      add=tint*wisp*hz*0.025*L;
    }
  }
  float tHit=1e9;float mat=0.0;
  vec2 bb=boxHit(ro,rd0,vec3(-1.68,-0.01,-0.62),vec3(2.16,0.68,0.62));
  if(bb.x<bb.y&&bb.y>0.0){
    float t=max(bb.x,0.0);
    for(int i=0;i<120;i++){
      if(float(i)>=STEPS)break;
      vec2 h=map(ro+rd0*t);
      if(h.x<0.0007*t){tHit=t;mat=h.y;break;}
      t+=h.x*0.9;
      if(t>bb.y)break;
    }
  }
  float tg=rd.y<0.0?-ro.y/rd.y:1e9;
  vec3 col;
  float onIngot=0.0;
  vec3 L1=normalize(vec3(-0.25,1.0,-0.45));
  if(tHit<tg){
    onIngot=1.0;
    rd=rd0;
    vec3 p=ro+rd*tHit;
    vec3 n=nrm(p);
    float h=heatAt(p,mat);
    if(mat<1.5){
      vec3 q=p-vec3(0.0,BH.y,0.0);
      if(n.y>0.85){
        vec2 su=vec2(0.5-q.x/2.0,0.5+q.z/0.6);
        if(su.x>0.0&&su.x<1.0&&su.y>0.0&&su.y<1.0){
          float e=1.0/512.0;
          float s0=texture2D(S,su).r;
          float sx=texture2D(S,su+vec2(e,0.0)).r-texture2D(S,su-vec2(e,0.0)).r;
          float sz=texture2D(S,su+vec2(0.0,e*4.0)).r-texture2D(S,su-vec2(0.0,e*4.0)).r;
          n=normalize(n+vec3(-sx,0.0,sz)*0.6);
          h*=1.0-0.12*s0;
        }
      }
      float br=vn(vec2(p.x*1.5,p.z*180.0+p.y*180.0))*0.5+vn(vec2(p.x*0.7,p.z*60.0+p.y*60.0))*0.5;
      n=normalize(n+vec3(0.0,(br-0.5)*0.025,(br-0.5)*0.025));
    }
    float ao=clamp(0.45+0.55*sdf(p+n*0.12)/0.12,0.0,1.0);
    vec3 r=reflect(rd,n);
    float fr=pow(1.0-max(dot(n,-rd),0.0),5.0);
    if(mat>3.5){
      vec3 f0=vec3(1.0,0.78,0.34);
      col=f0*env(r,0.25)*(0.7+0.3*fr)*ao;
    }else if(mat>2.5){
      col=vec3(0.012)*ao+env(r,0.4)*0.05;
    }else{
      float rough=mat>1.5?0.2:mix(0.3,0.14,h);
      vec3 f0=mat>1.5?vec3(0.82,0.83,0.84):vec3(0.95,0.94,0.91);
      f0*=mix(1.0,0.07,smoothstep(0.3,0.85,h));
      vec3 spec=env(r,rough)*mix(f0,vec3(1.0),fr);
      float sh=shadow(p+n*0.01,L1);
      spec*=mix(0.55,1.0,sh);
      col=spec*ao;
      float fb=fbm(p.xz*2.4+vec2(p.y*3.0,T*0.05));
      float crust=0.25+1.5*fb*fb*1.6;
      col+=glow(h)*mix(1.0,crust,smoothstep(0.2,0.8,h))*0.8;
    }
  }else if(tg<1e8){
    vec3 p=ro+rd*tg;
    vec2 xz=p.xz;
    float n1=fbm(xz*0.85);
    float n2=fbm(vec2(xz.x*0.9+xz.y*0.4,xz.y*2.6-xz.x*0.3)+n1*2.0);
    float e=0.02;
    float hx=fbm(xz*0.85*3.0+vec2(e,0.0));
    float hy=fbm(xz*0.85*3.0+vec2(0.0,e));
    float h0=fbm(xz*0.85*3.0);
    vec3 n=normalize(vec3((h0-hx)*0.9,1.0,(h0-hy)*0.9));
    float alb=0.028+0.03*n1+0.022*n2;
    vec2 c0=xz-vec2(0.3,0.0);
    float pool=exp(-dot(c0,c0)*0.17);
    float sd=sdf(p+vec3(0.0,0.02,0.0));
    float sh=1.0;
    if(length(c0)<5.0)sh=shadow(p+vec3(0.0,0.002,0.0),L1);
    float ao=0.25+0.75*smoothstep(0.0,0.55,sdf(p+vec3(0.0,0.18,0.0)));
    col=vec3(alb)*(0.02+1.15*pool*mix(0.25,1.0,sh))*ao;
    vec3 r=reflect(rd,n);
    float fr=pow(1.0-max(dot(n,-rd),0.0),5.0);
    col+=env(r,0.65)*(0.035+0.2*fr)*(0.5+0.5*n2)*mix(0.35,1.0,sh)*ao*pool;
    vec3 gp=vec3(clamp(p.x,-BH.x,BH.x),BH.y,clamp(p.z,-BH.z,BH.z));
    float gh=heatAt(gp,1.0);
    col+=glow(gh)*exp(-max(sd,0.0)*3.0)*0.45*(0.6+0.4*n1);
    float far=smoothstep(1.8,5.2,length(c0));
    col=mix(col,vec3(BGL),far);
  }else{
    col=vec3(BGL);
  }
  col+=add;
  col=aces(col*1.15);
  col=pow(col,vec3(1.0/2.2));
  vec2 s=frag/R;
  vec2 q2=(s-vec2(0.5,0.5))*vec2(R.x/R.y,1.0);
  float vg=1.0-smoothstep(0.3,0.58,length(q2*vec2(0.85,1.05)));
  float rect=smoothstep(0.0,0.03,s.x)*smoothstep(1.0,0.97,s.x)*smoothstep(0.0,0.03,s.y)*smoothstep(1.0,0.97,s.y);
  float edge=mix(vg,1.0,onIngot)*rect;
  col=mix(BG,col,edge);
  col+=(h21(frag+fract(T))-0.5)/255.0;
  gl_FragColor=vec4(col,1.0);
}
`;

function stampTexture(gl) {
  const c = document.createElement("canvas");
  c.width = 1024;
  c.height = 256;
  const x = c.getContext("2d");
  x.fillStyle = "#000";
  x.fillRect(0, 0, 1024, 256);
  x.filter = "blur(3px)";
  x.fillStyle = "#fff";
  x.textAlign = "center";
  x.textBaseline = "middle";
  x.font = "600 128px -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif";
  if ("letterSpacing" in x) x.letterSpacing = "40px";
  x.save();
  x.translate(512, 128);
  x.scale(1, -1);
  x.fillText("INGOT", 0, 4);
  x.restore();
  const t = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, c);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  return t;
}

function software(gl) {
  const e = gl.getExtension("WEBGL_debug_renderer_info");
  if (!e) return false;
  const r = String(gl.getParameter(e.UNMASKED_RENDERER_WEBGL) || "");
  return /swiftshader|llvmpipe|softpipe|software|basic render/i.test(r);
}

export function probe() {
  try {
    const c = document.createElement("canvas");
    const gl = c.getContext("webgl");
    if (!gl) return "none";
    const s = software(gl);
    const l = gl.getExtension("WEBGL_lose_context");
    if (l) l.loseContext();
    return s ? "software" : "ok";
  } catch (e) {
    return "none";
  }
}

export function mount(canvas, opt = {}) {
  const gl = canvas.getContext("webgl", {
    antialias: false,
    alpha: false,
    depth: false,
    stencil: false,
    premultipliedAlpha: false,
    powerPreference: "high-performance",
    preserveDrawingBuffer: !!opt.preserve,
  });
  if (!gl) return null;
  const small = Math.min(window.innerWidth, window.innerHeight) < 700 || (navigator.hardwareConcurrency || 8) <= 4;
  const floor = Math.min(window.devicePixelRatio || 1, small ? 0.75 : 1);
  const bgRaw = opt.bg || [23, 23, 22];
  const bg = bgRaw.map((v) => v / 255);
  const aces = (x) => Math.min(1, Math.max(0, (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)));
  const want = bgRaw[0] / 255;
  let lo = 0, hi = 1;
  for (let i = 0; i < 40; i++) {
    const m = (lo + hi) / 2;
    if (Math.pow(aces(m * 1.15), 1 / 2.2) < want) lo = m;
    else hi = m;
  }
  const bgl = (lo + hi) / 2;
  const pose = Object.assign({ yaw: 2.3, pitch: 0.52, dist: 8.1, fl: 2.35, tx: 0.2, ty: 0.25, vx: 0.0, vy: 0.0 }, opt.pose || {});

  const sh = (type, src) => {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    return s;
  };
  const vs = sh(gl.VERTEX_SHADER, VS);
  const fs = sh(gl.FRAGMENT_SHADER, FS);
  const pr = gl.createProgram();
  gl.attachShader(pr, vs);
  gl.attachShader(pr, fs);
  gl.linkProgram(pr);
  const par = gl.getExtension("KHR_parallel_shader_compile");

  const st = {
    cooling: opt.cooling == null ? 1 : opt.cooling,
    shown: opt.cooling == null ? 1 : opt.cooling,
    time: 0,
    px: 0,
    py: 0,
    sx: 0,
    sy: 0,
    drag: 0,
    dragV: 0,
    dragging: false,
    lastX: 0,
    scroll: 0,
    visible: true,
    raf: 0,
    scale: Math.min(window.devicePixelRatio || 1, small ? 1.25 : 1.75),
    frames: [],
    running: false,
    destroyed: false,
  };

  let U = null;
  let buf = null;
  let tex = null;

  function setup() {
    if (!gl.getProgramParameter(pr, gl.LINK_STATUS)) return false;
    gl.useProgram(pr);
    buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const a = gl.getAttribLocation(pr, "a");
    gl.enableVertexAttribArray(a);
    gl.vertexAttribPointer(a, 2, gl.FLOAT, false, 0, 0);
    U = {};
    ["R", "VO", "T", "C", "CP", "CF", "CR", "CU", "FL", "S", "BG", "BGL", "STEPS", "OCT"].forEach((k) => (U[k] = gl.getUniformLocation(pr, k)));
    tex = stampTexture(gl);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.uniform1i(U.S, 0);
    gl.uniform3f(U.BG, bg[0], bg[1], bg[2]);
    gl.uniform1f(U.BGL, bgl);
    return true;
  }

  function size() {
    const w = Math.max(1, Math.round(canvas.clientWidth * st.scale));
    const h = Math.max(1, Math.round(canvas.clientHeight * st.scale));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
  }

  function draw() {
    size();
    gl.viewport(0, 0, canvas.width, canvas.height);
    const k = 0.06;
    st.sx += (st.px - st.sx) * k;
    st.sy += (st.py - st.sy) * k;
    if (!st.dragging) {
      st.drag += st.dragV;
      st.dragV *= 0.92;
      st.drag *= 0.985;
    }
    st.shown += (st.cooling - st.shown) * 0.12;
    const t = st.time;
    const sway = opt.still ? 0 : Math.sin(t * 0.21) * 0.07;
    const yaw = pose.yaw + sway + st.sx * 0.16 + st.drag;
    const pitch = Math.min(1.2, Math.max(0.12, pose.pitch + st.sy * 0.07 + st.scroll * 0.18));
    const d = pose.dist;
    const tx = pose.tx, ty = pose.ty;
    const cp = [tx + d * Math.cos(pitch) * Math.sin(yaw), ty + d * Math.sin(pitch), d * Math.cos(pitch) * Math.cos(yaw)];
    let f = [tx - cp[0], ty - cp[1], -cp[2]];
    const fl = Math.hypot(f[0], f[1], f[2]);
    f = f.map((v) => v / fl);
    const rl = Math.hypot(f[2], f[0]);
    const r = [-f[2] / rl, 0, f[0] / rl];
    const u = [-r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1]];
    gl.uniform2f(U.R, canvas.width, canvas.height);
    gl.uniform2f(U.VO, pose.vx, pose.vy);
    gl.uniform1f(U.T, t);
    gl.uniform1f(U.C, st.shown);
    gl.uniform3f(U.CP, cp[0], cp[1], cp[2]);
    gl.uniform3f(U.CF, f[0], f[1], f[2]);
    gl.uniform3f(U.CR, r[0], r[1], r[2]);
    gl.uniform3f(U.CU, u[0], u[1], u[2]);
    gl.uniform1f(U.FL, pose.fl);
    gl.uniform1f(U.STEPS, small ? 70 : 110);
    gl.uniform1f(U.OCT, small ? 3 : 4);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  let last = 0;
  function loop(now) {
    st.raf = 0;
    if (st.destroyed || !st.running) return;
    const dt = last ? Math.min(0.05, (now - last) / 1000) : 0.016;
    last = now;
    st.time += dt;
    draw();
    st.frames.push(dt);
    if (st.frames.length >= 40) {
      const avg = st.frames.reduce((a, b) => a + b, 0) / st.frames.length;
      st.frames.length = 0;
      if (avg > 0.024 && st.scale > floor) st.scale = Math.max(floor, st.scale * 0.82);
      else if (avg < 0.0135 && st.scale < Math.min(window.devicePixelRatio || 1, small ? 1.25 : 1.75)) st.scale = Math.min(window.devicePixelRatio || 1, st.scale * 1.08);
    }
    schedule();
  }

  function active() {
    return st.visible && document.visibilityState === "visible";
  }

  function schedule() {
    if (!st.raf && st.running && active()) st.raf = requestAnimationFrame(loop);
  }

  function start() {
    st.running = true;
    last = 0;
    schedule();
  }

  function stop() {
    st.running = false;
    if (st.raf) cancelAnimationFrame(st.raf);
    st.raf = 0;
  }

  const io = new IntersectionObserver((es) => {
    st.visible = es[0].isIntersecting;
    last = 0;
    schedule();
  });
  io.observe(canvas);
  const onVis = () => {
    last = 0;
    schedule();
  };
  document.addEventListener("visibilitychange", onVis);

  const onMove = (e) => {
    if (!st.visible) return;
    st.px = (e.clientX / window.innerWidth) * 2 - 1;
    st.py = (e.clientY / window.innerHeight) * 2 - 1;
    if (st.dragging) {
      const dx = e.clientX - st.lastX;
      st.lastX = e.clientX;
      st.drag = Math.max(-1.1, Math.min(1.1, st.drag + dx * 0.006));
      st.dragV = dx * 0.006;
    }
  };
  const onDown = (e) => {
    st.dragging = true;
    st.lastX = e.clientX;
    st.dragV = 0;
    canvas.setPointerCapture && canvas.setPointerCapture(e.pointerId);
  };
  const onUp = () => {
    st.dragging = false;
  };
  const onScroll = () => {
    const rc = canvas.getBoundingClientRect();
    st.scroll = Math.max(0, Math.min(1, -rc.top / Math.max(1, rc.height)));
  };
  if (!opt.still) {
    window.addEventListener("pointermove", onMove, { passive: true });
    canvas.addEventListener("pointerdown", onDown);
    window.addEventListener("pointerup", onUp, { passive: true });
    window.addEventListener("pointercancel", onUp, { passive: true });
    window.addEventListener("scroll", onScroll, { passive: true });
  }

  const ready = new Promise((resolve, reject) => {
    const check = () => {
      if (par && !gl.getProgramParameter(pr, par.COMPLETION_STATUS_KHR)) {
        setTimeout(check, 30);
        return;
      }
      if (!setup()) {
        reject(new Error(gl.getShaderInfoLog(fs) || gl.getProgramInfoLog(pr) || "link failed"));
        return;
      }
      draw();
      resolve();
    };
    check();
  });

  return {
    ready,
    start,
    stop,
    setCooling(c) {
      st.cooling = Math.max(0, Math.min(1, c));
    },
    jump(c) {
      st.cooling = st.shown = Math.max(0, Math.min(1, c));
    },
    renderAt(time, c, sx = 0, sy = 0) {
      st.time = time;
      st.cooling = st.shown = c;
      st.px = st.sx = sx;
      st.py = st.sy = sy;
      draw();
    },
    setScale(s) {
      st.scale = s;
    },
    step(dt) {
      st.time += dt;
      draw();
    },
    destroy() {
      st.destroyed = true;
      stop();
      io.disconnect();
      document.removeEventListener("visibilitychange", onVis);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("scroll", onScroll);
    },
  };
}


// AruanNR PSX. Use the console grid for repeated sprite texels and the
// actual render grid for polygon edges. Each output depends on one frame.
fn psx_delta(a: vec3f, b: vec3f) -> f32 {
    let v = abs(a - b);
    return max(v.r, max(v.g, v.b));
}

fn anr_psx(tex: texture_2d<f32>, smp: sampler, uv: vec2f, footprint: vec2f,
           lo: vec2f, hi: vec2f, native_size: vec2f, amount: f32, profile: u32,
           flags: u32) -> vec4f {
    let p = clamp(uv, lo, hi);
    let src = textureSampleLevel(tex, smp, p, 0.0);
    if (amount <= 0.0) { return src; }
    let dims = vec2f(textureDimensions(tex));
    let grid = clamp(native_size, vec2f(1.0), dims);
    if (profile >= 3u) {
        let contour = art_contour(tex,smp,p,lo,hi,grid,footprint*grid/dims,profile==4u);
        return vec4f(mix(src.rgb,contour,clamp(amount,0.0,1.0)),src.a);
    }
    let step_uv = 1.0 / grid;
    let phase = fract(p * grid) - 0.5;
    let mid = p - phase * step_uv;
    let x = vec2f(step_uv.x, 0.0);
    let y = vec2f(0.0, step_uv.y);
    let m = textureSampleLevel(tex, smp, clamp(mid,lo,hi), 0.0).rgb;
    let l = textureSampleLevel(tex, smp, clamp(mid-x,lo,hi), 0.0).rgb;
    let r = textureSampleLevel(tex, smp, clamp(mid+x,lo,hi), 0.0).rgb;
    let t = textureSampleLevel(tex, smp, clamp(mid-y,lo,hi), 0.0).rgb;
    let b = textureSampleLevel(tex, smp, clamp(mid+y,lo,hi), 0.0).rgb;
    let avg = 0.25 * (l+r+t+b);
    let extent = max(max(l,r),max(t,b)) - min(min(l,r),min(t,b));
    let spread = max(extent.r, max(extent.g,extent.b));
    let contrast = psx_delta(m, avg);
    let yv = vec3f(0.299,0.587,0.114);
    let sides = vec4f(dot(m-l,yv),dot(m-r,yv),dot(m-t,yv),dot(m-b,yv));
    // Opposite edges of a one-pixel stroke must face the same way.
    let ridge = max(min(sides.xz,sides.yw),min(-sides.xz,-sides.yw));
    let ink = select(0.0, smoothstep(0.15,0.43,max(ridge.x,ridge.y)), (flags & 1u) != 0u);
    let area = footprint * grid / dims;
    let magnify = 1.0 - smoothstep(0.60,1.02,max(area.x,area.y));
    let neural = anr_rgb(tex,smp,p,footprint,lo,hi,1.0,0.0).rgb;
    // Do not snap a subpixel triangle to a native sprite cell. Test the
    // interior of the cell away from bilinear transitions on scaled grids.
    let probe = mid + phase * max(step_uv - 1.0/dims, vec2f(0.0));
    let fine = textureSampleLevel(tex,smp,clamp(probe,lo,hi),0.0).rgb;
    let uniformity = 1.0 - smoothstep(0.012,0.085,psx_delta(fine,m));
    let local_lo = min(m,min(min(l,r),min(t,b)));
    let local_hi = max(m,max(max(l,r),max(t,b)));
    let detail = clamp(m-avg,vec3f(-0.15),vec3f(0.15));
    var result = neural;
    if (profile == 2u) {
        // Preserve the palette across most of a sprite cell. Only bevel a
        // corner if its two adjoining colours agree and both far sides
        // continue the centre colour. Never remove an isolated dot.
        let a = select(l,r,phase.x >= 0.0);
        let c = select(t,b,phase.y >= 0.0);
        let far = max(psx_delta(m,select(r,l,phase.x >= 0.0)),
                      psx_delta(m,select(b,t,phase.y >= 0.0)));
        let edge = psx_delta(m,0.5*(a+c));
        let agree = 1.0 - smoothstep(0.06,0.38,(psx_delta(a,c)+far)/(0.05+edge));
        let bevel = agree * smoothstep(0.65,0.92,abs(phase.x)+abs(phase.y));
        let palette = mix(m,(a+c)*0.5,bevel*(1.0-ink));
        result = mix(neural, palette, 0.90*magnify*uniformity);
    } else if (profile == 1u) {
        // Smooth a sloping boundary along its more continuous diagonal.
        // On scaled frames preserve finer rasterization in the foreground.
        let ax = select(-x,x,phase.x >= 0.0);
        let ay = select(-y,y,phase.y >= 0.0);
        let a = select(l,r,phase.x >= 0.0);
        let c = select(t,b,phase.y >= 0.0);
        let d = textureSampleLevel(tex,smp,clamp(mid+ax+ay,lo,hi),0.0).rgb;
        let diag = psx_delta(m,d) - psx_delta(a,c);
        let f = abs(phase);
        let linear = mix(mix(m,a,f.x),mix(c,d,f.x),f.y);
        let across = m + f.x*(a-m) + f.y*(c-m);
        let along = across + min(f.x,f.y)*(m+d-a-c);
        let guided = select(along,across,diag>0.0);
        let direction = clamp((guided-linear)*smoothstep(0.04,0.28,abs(diag)),
                              vec3f(-0.12),vec3f(0.12));
        // Reconstruct from the original grid even when the GPU has
        // repeated a texel eight times. The old path sharpened the
        // already magnified staircase and barely touched its interior.
        let slope = clamp(linear + 0.85*direction,local_lo,local_hi);
        let repair = mix(neural, slope, 0.72);
        result = mix(neural,repair,uniformity*magnify*(1.0-0.8*ink));
    } else {
        // Low-amplitude detail lift for 3D surfaces, suppressed at silhouettes.
        let gain = 0.20 * (1.0-smoothstep(0.12,0.48,spread));
        result = mix(neural,clamp(neural+detail*gain,local_lo,local_hi),uniformity*magnify);
    }
    if ((flags & 2u) != 0u) {
        // A checkerboard has four similar axial neighbours, and matching
        // diagonals. Limit its contrast to avoid smearing fences and type.
        let off = vec2f(step_uv.x,-step_uv.y);
        let diag1 = textureSampleLevel(tex,smp,clamp(mid+step_uv,lo,hi),0.0).rgb;
        let diag2 = textureSampleLevel(tex,smp,clamp(mid-off,lo,hi),0.0).rgb;
        let error = max(spread,max(psx_delta(m,diag1),psx_delta(m,diag2)));
        let checker = (1.0-smoothstep(0.15,0.78,error/(0.004+contrast))) *
                      smoothstep(0.004,0.019,contrast) * (1.0-smoothstep(0.09,0.19,contrast));
        result = mix(result,0.5*(m+avg),checker*uniformity*0.94);
    }
    // A one-render-pixel kernel misses filtered sprites at high internal
    // scales. Use continuous, native-spaced samples for local contrast.
    if (profile != 2u && magnify > 0.0) {
        let dx = x * 0.82;
        let dy = y * 0.82;
        let west = textureSampleLevel(tex,smp,clamp(p-dx,lo,hi),0.0).rgb;
        let east = textureSampleLevel(tex,smp,clamp(p+dx,lo,hi),0.0).rgb;
        let north = textureSampleLevel(tex,smp,clamp(p-dy,lo,hi),0.0).rgb;
        let south = textureSampleLevel(tex,smp,clamp(p+dy,lo,hi),0.0).rgb;
        let band = dot(src.rgb - 0.25*(west+east+north+south),yv);
        let weight = select(0.35,0.64,profile==1u) * magnify;
        let lift = clamp(weight*band,-0.05,0.05) * (1.0-smoothstep(0.24,0.5,abs(band)));
        let lower = min(src.rgb,min(min(west,east),min(north,south)));
        let upper = max(src.rgb,max(max(west,east),max(north,south)));
        result += clamp(vec3f(lift), lower-src.rgb, upper-src.rgb);
    }
    // Preserve stroke centres but leave edge coverage intact.
    let core = 1.0 - smoothstep(0.24,0.5,max(abs(phase.x),abs(phase.y)));
    result = mix(result,m,ink*magnify*uniformity*core*0.85);
    return vec4f(mix(src.rgb,result,clamp(amount,0.0,1.0)),src.a);
}

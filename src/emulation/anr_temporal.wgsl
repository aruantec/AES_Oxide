// AruanNR 0.3.0 | Copyright (c) 2026 aruantec
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
// Resolve against the preceding unfiltered game frame. The host excludes
// skipped frames, state jumps and resizes. No recurrent colour feedback.
fn anr_read(t: texture_2d<f32>, s: sampler, p: vec2f, lo: vec2f, hi: vec2f) -> vec3f {
    return textureSampleLevel(t, s, clamp(p, lo, hi), 0.0).rgb;
}

fn anr_peak(x: vec3f) -> f32 {
    return max(abs(x.r), max(abs(x.g), abs(x.b)));
}

fn anr_temporal(tex: texture_2d<f32>, prev: texture_2d<f32>, smp: sampler,
                uv: vec2f, footprint: vec2f, lo: vec2f, hi: vec2f,
                amount: f32, integer_origin: f32) -> vec4f {
    let spatial = anr_rgb(tex, smp, uv, footprint, lo, hi, amount, integer_origin);
    let fade = 1.0 - smoothstep(1.25, 2.0, max(footprint.x, footprint.y));
    if (fade <= 0.0) { return spatial; }

    let px = 1.0 / vec2f(textureDimensions(tex));
    let phase = clamp((1.0 - footprint) * 0.5, vec2f(0.0), vec2f(0.5));
    let p = clamp(uv + px * phase * integer_origin, lo, hi);
    let cur = anr_read(tex,smp,p,lo,hi);
    let old = anr_read(prev,smp,p,lo,hi);
    let change = anr_peak(cur-old);
    // Identical fields (e.g. 30 Hz graphics on a 60 Hz console) must
    // reproduce the spatial result, with no second sharpening pass.
    if (change < 0.001 || change > 0.23) { return spatial; }

    let x = vec2f(px.x,0.0);
    let y = vec2f(0.0,px.y);
    let l = anr_read(tex,smp,p-x,lo,hi);
    let r = anr_read(tex,smp,p+x,lo,hi);
    let t = anr_read(tex,smp,p-y,lo,hi);
    let b = anr_read(tex,smp,p+y,lo,hi);
    let lower = min(cur,min(min(l,r),min(t,b)));
    let upper = max(cur,max(max(l,r),max(t,b)));
    // A flat or noisy patch cannot constrain motion. Keep it entirely
    // current, even if a nearby history sample happens to match.
    let Y = vec3f(0.299,0.587,0.114);
    let gradient = vec2f(dot(r-l,Y),dot(b-t,Y))*0.5;
    let edge = smoothstep(0.016,0.044,length(gradient));
    if (edge <= 0.0) { return spatial; }
    let hl0 = anr_read(prev,smp,p-x,lo,hi);
    let hr0 = anr_read(prev,smp,p+x,lo,hi);
    let ht0 = anr_read(prev,smp,p-y,lo,hi);
    let hb0 = anr_read(prev,smp,p+y,lo,hi);
    // Fit backward translation to four quadrants of a cross. Both images
    // contribute to the derivatives, so a change in one pixel alone is
    // insufficient evidence of movement. Use luma for motion, RGB for veto.
    let now = vec4f(dot(l,Y),dot(r,Y),dot(t,Y),dot(b,Y));
    let before = vec4f(dot(hl0,Y),dot(hr0,Y),dot(ht0,Y),dot(hb0,Y));
    let m = 0.5*(now+before);
    let center = 0.5*dot(cur+old,Y);
    let gx = vec2f(center-m.x,m.y-center).xyxy;
    let gy = vec2f(center-m.z,m.w-center).xxyy;
    let diff = now-before;
    let dt = 0.25*(diff.xyxy+diff.zzww+2.0*dot(cur-old,Y));
    let xx = dot(gx,gx)+0.00055;
    let yy = dot(gy,gy)+0.00055;
    let xy = dot(gx,gy);
    let xt = dot(gx,dt);
    let yt = dot(gy,dt);
    let motion = vec2f(yy*xt-xy*yt,xx*yt-xy*xt)/(xx*yy-xy*xy);
    if (dot(motion,motion) > 0.85) { return spatial; }

    // Only borrow detail when the previous image actually sampled closer
    // to the desired position. Never modify a known current-frame sample.
    let f = fract(p*vec2f(textureDimensions(tex)))-0.5;
    let hphase = fract(f+motion+0.5)-0.5;
    let benefit = smoothstep(0.0,0.10,dot(f,f)-dot(hphase,hphase));
    if (benefit <= 0.0) { return spatial; }
    let q = p+motion*px;
    if (any(q<lo) || any(q>hi)) { return spatial; }
    let h = anr_read(prev,smp,q,lo,hi);
    let hl = anr_read(prev,smp,q-x,lo,hi);
    let hr = anr_read(prev,smp,q+x,lo,hi);
    let ht = anr_read(prev,smp,q-y,lo,hi);
    let hb = anr_read(prev,smp,q+y,lo,hi);
    let err = max(max(anr_peak(l-hl),anr_peak(r-hr)),max(anr_peak(t-ht),anr_peak(b-hb)));
    let confidence = (1.0-smoothstep(0.027,0.105,err)) *
                     (1.0-smoothstep(0.012,0.058,anr_peak(h-cur)));
    // A single luminance correction keeps stale chroma out of new pixels.
    // Constrain it to the current cross and never feed it into history.
    let high = dot(h - 0.25*(hl+hr+ht+hb),Y);
    let estimate = dot(h-spatial.rgb,Y)+0.16*high;
    let delta = clamp(estimate,-0.030,0.030) * (0.42*confidence*benefit*edge*fade*amount);
    let out = clamp(spatial.rgb+delta,min(lower,spatial.rgb),max(upper,spatial.rgb));
    return vec4f(out,spatial.a);
}

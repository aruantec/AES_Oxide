// AruanNR pixel art contours. Original single-pass filter on the game grid.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
fn art_distance(a: vec3f, b: vec3f) -> f32 {
    let v = a-b;
    return abs(dot(v,vec3f(0.26,0.62,0.12))) + 0.30*length(v);
}
fn art_sample(tex: texture_2d<f32>, smp: sampler, uv: vec2f, lo: vec2f, hi: vec2f) -> vec3f {
    return textureSampleLevel(tex,smp,clamp(uv,lo,hi),0.0).rgb;
}
fn art_contour(tex: texture_2d<f32>, smp: sampler, uv: vec2f, lo: vec2f, hi: vec2f,
               grid: vec2f, footprint: vec2f, curves: bool) -> vec3f {
    let original = art_sample(tex,smp,uv,lo,hi);
    let extent = max(footprint.x,footprint.y);
    if (extent >= 1.0) { return original; }
    let f = fract(uv*grid)-0.5;
    let c = uv-f/grid;
    let x = vec2f(select(-1.0,1.0,f.x>=0.0)/grid.x,0.0);
    let y = vec2f(0.0,select(-1.0,1.0,f.y>=0.0)/grid.y);
    let m = art_sample(tex,smp,c,lo,hi);
    let a = art_sample(tex,smp,c+x,lo,hi);
    let b = art_sample(tex,smp,c+y,lo,hi);
    let d = art_sample(tex,smp,c+x+y,lo,hi);
    let l = art_sample(tex,smp,c-x,lo,hi);
    let t = art_sample(tex,smp,c-y,lo,hi);
    let ax = art_distance(m,a);
    let ay = art_distance(m,b);
    let scale = 0.012+min(ax,ay);
    // Opposite edges of a thin stroke, a checker and an isolated dot
    // must keep the original centre. Fit the boundary only on a bend.
    let support = max(art_distance(m,l),art_distance(m,t));
    let crossing = art_distance(a,b);
    let diagonal = art_distance(m,d);
    let bend = smoothstep(0.18,0.86,(diagonal-crossing)/scale);
    let strength = bend*(1.0-smoothstep(0.10,0.85,support/scale))
        *(1.0-smoothstep(0.07,0.56,crossing/scale))*smoothstep(0.03,0.16,scale);
    let fwd_x = art_sample(tex,smp,c+x-y,lo,hi);
    let fwd_y = art_sample(tex,smp,c+y-x,lo,hi);
    let ramp = max(0.04,extent*0.65);
    let pos = abs(f);
    var mix_color = select(a,b,ax>ay);
    var coverage = 0.0;
    if (curves) {
        // Extend the tangent by a second pixel. A long straight run
        // bends less than a short round cap at the end of a staircase.
        let tail_x = art_sample(tex,smp,c+x-2.0*y,lo,hi);
        let tail_y = art_sample(tex,smp,c+y-2.0*x,lo,hi);
        let run_x = 1.0-smoothstep(0.12,0.9,(art_distance(a,fwd_x)+art_distance(a,tail_x)*0.45)/scale);
        let run_y = 1.0-smoothstep(0.12,0.9,(art_distance(b,fwd_y)+art_distance(b,tail_y)*0.45)/scale);
        let radius = length(pos*vec2f(1.0-0.38*run_y,1.0-0.38*run_x));
        let shape = mix(pos.x+pos.y-0.53, radius-0.47, 0.45+0.55*max(run_x,run_y));
        coverage = smoothstep(-ramp,ramp,shape);
        mix_color = mix(a,b,0.5 + pos.y-pos.x);
    } else {
        // Straight or shallow chamfer, with a narrow antialias fringe.
        let lean = clamp((art_distance(a,fwd_x)-art_distance(b,fwd_y))/scale,-1.,1.);
        let edge = dot(pos,vec2f(1.0-0.48*max(lean,0.),1.0+0.48*min(lean,0.)));
        coverage = smoothstep(0.52-ramp,0.52+ramp,edge);
    }
    let result = mix(m,mix_color,coverage*strength);
    return mix(result,original,smoothstep(0.5,1.0,extent));
}

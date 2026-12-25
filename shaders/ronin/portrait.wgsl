// The first slot of the Shadertoy uniform block.
struct Globals {
    screen_time: vec4f,
}
@group(0) @binding(0) var<uniform> g: Globals;
struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) local: vec4f,
    @location(1) normal: vec3f,
}
@vertex
fn vs_main(@location(0) pos: vec3f, @location(1) normal: vec3f, @location(2) data: vec4f) -> VOut {
    let t = g.screen_time.w;
    let phase = 1.58*t + 0.21*sin(0.79*t) - 1.4;
    let air = 0.5 + 0.5*sin(phase) + 0.055*sin(phase*2.);
    // Scale chest and shoulder travel independently of the subtle head lift.
    let strength = 0.50;
    let breath = strength * air;
    let rise = strength * (air-0.4);
    // Layer 4 is part of Ronin's hair and must follow the rigid head.
    if data.w < 0. {
        let rest = vec2f(data.x-768., 512.-data.y);
        let rib = smoothstep(data.z-52.,data.z+120.,data.y);
        let base = 1.-smoothstep(740.,1024.,data.y);
        var chest = pos;
        chest.z += 13.*breath*base;
        chest.y += 14.*rise*base;
        chest.x *= 1.+0.011*rise*base;
        let skull = rest + vec2f(0.,2.8*rise);
        let point = mix(skull,chest.xy/(1.-chest.z/1550.),rib);
        let aspect = g.screen_time.x/g.screen_time.y;
        let zoom = clamp(aspect/1.26,1.,1.24);
        let screen = vec2f(point.x*zoom,(point.y-512.)*zoom+512.);
        return VOut(vec4f(screen/vec2f(512.*aspect,512.),0.,1.),data,normal);
    }
    let film = vec2f(470.5*g.screen_time.x/g.screen_time.y,470.5);

    // Every point on the skull, mask and hair follows the same translation.
    // Use the rest projection directly so neither depth nor the kick can
    // change the spacing between facial features.
    let rest = vec2f(data.x-836.,470.5-data.y);
    let head = rest + vec2f(0.,1.224*(air-0.4));
    var screen = head;
    if data.w < 2.5 {
        // Keep the part of the collar under the respirator attached to it.
        // Transition to full expansion across the clavicles and shoulders.
        let shoulder = smoothstep(128.,356.,abs(pos.x));
        let chest = smoothstep(523.,688.,data.y);
        let weight = max(chest,smoothstep(130.,235.,abs(rest.x)));
        let lift = 1. - smoothstep(545.,1010.,data.y);
        var p = pos;
        p.y += rise*lift*(9.+5.*shoulder);
        p.x *= 1.+0.014*rise*lift;
        p.z += 14.*breath*(1.-0.52*shoulder)*chest;
        if data.w < 1.5 { p.x += 1.8*breath; }
        screen = mix(head,p.xy/(1.-p.z/1550.),weight);
    }
    return VOut(vec4f(screen/film,0.,1.),data,normal);
}

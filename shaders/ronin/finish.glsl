float hash(float n){return fract(sin(n*51.379)*4724.61);}
float bump(float t,float t0){return 1.-smoothstep(.043,.16,abs(t-t0));}
void mainImage(out vec4 frag, in vec2 fc){
    vec3 energy=vec3(u_aesPulse,u_aesMid,u_aesHigh);
    vec2 uv=vec2(fc.x/iResolution.x,1.-fc.y/iResolution.y);
    // Shift complete scanlines of the composited scene. AES draws the
    // controls separately, after this pass. Repeat during long tracks.
    float t=mod(iTime,20.);
    float glitch=max(bump(t,3.41),max(bump(t,9.78),bump(t,16.33)));
    vec2 p=uv;
    vec3 c;
    if(glitch>0.){
        float id=floor(uv.y*43.)+floor(t*31.)*73.;
        float dx=(hash(id)-.5)*.035*step(.67,hash(id+2.));
        dx+=(hash(floor(uv.y*202.)+floor(t*31.))-.5)*.018*step(.91,hash(id-1.));
        p.x+=glitch*dx;
        float delta=glitch*(.0018+abs(dx)*.32);
        c=vec3(texture(iChannel1,p+vec2(delta,0)).r,texture(iChannel1,p).g,texture(iChannel1,p-vec2(delta,0)).b);
        c+=vec3(.04,.32,.6)*glitch*step(.95,hash(id))*step(.72,fract(uv.y*244.));
    }else{
        c=texture(iChannel1,p).rgb;
    }
    vec2 r=vec2(1./1920.,1./1080.);
    vec3 glow=vec3(0.);
    for(int i=0;i<8;i++){
        float a=float(i)*2.39996;vec2 d=vec2(cos(a),sin(a));
        vec3 v=texture(iChannel1,p+d*r*(3.+float(i)*1.72)).rgb;
        glow+=max(vec3(0.),v-.5);
    }
    c+=glow*(.043+.025*energy.x);
    c*=1.-.29*smoothstep(.34,.72,length((uv-.5)*vec2(1.,1.06)));
    // Roll off bright highlights behind the title, waveform and buttons.
    // Ease toward the edges to keep the reflections and cloth visible.
    float lower=smoothstep(.535,.665,uv.y);
    float weight=1.-.74*smoothstep(.275,.48,abs(uv.x-.5));
    float peak=max(c.r,max(c.g,c.b));
    float glare=max(peak-1.,0.);
    c/=1.+lower*weight*(.08+1.24*peak+glare);
    frag=vec4(c*u_fade,u_fade);
}

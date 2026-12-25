// Petals tumble in front of the composition. Their path leaves the face
// and player controls clear. Pixel Heart trades petals for little hearts.
float heart(vec2 p){
    p.x=abs(p.x);
    return min(length(p-vec2(.34,-.24))-.46,max(p.x+.85*p.y-.73,-p.y-.34));
}
vec3 koi(vec2 uv, float k){
    float t=.51*iTime+.62*k;
    float side=2.*k-1.;
    float aspect=iResolution.x/iResolution.y;
    vec2 center=vec2(.5+side*(.326+.109*cos(t)),.45+side*.20*sin(t*2.));
    vec2 dir=side*normalize(vec2(-.109*aspect*sin(t),.4*cos(2.*t)));
    vec2 p=(uv-center)*vec2(aspect,1.)*18.;
    vec2 q=vec2(dot(p,dir),dot(p,vec2(-dir.y,dir.x)));
    float a=sin(9.*iTime+q.x*3.+k);
    q.y+=.13*a*smoothstep(-.12,.8,-q.x);
    float body=length((q-vec2(.04,0.))*vec2(1.12,3.8));
    float tail=length((q+vec2(.97,0.))*vec2(2.85,2.4));
    float fin=length(vec2(q.x+.12,abs(q.y)-.23)*vec2(3.2,6.));
    float light=1.-smoothstep(.88,1.04,body);
    light+=.8*(1.-smoothstep(.86,1.08,tail))*smoothstep(.03,.24,abs(q.y)+.11*(q.x+1.));
    light+=.55*(1.-smoothstep(.68,1.12,fin));
    vec3 fish=neon(.52+.06*k)*light+vec3(.88,.7,.52)*bell((body-.91)*12.);
    fish*=1.-.94*bell(length(q-vec2(.54,-.061))*16.);
    // Trace the recent path in short segments, including the turns.
    float trail=0.;
    if(abs(uv.x-center.x)<.22){
        vec2 prev=center;
        for(int i=1;i<=12;i++){
            float a0=t-.115*float(i);
            vec2 next=vec2(.5+side*(.326+.109*cos(a0)),.45+side*.20*sin(2.*a0));
            vec2 seg=next-prev;
            vec2 dist=uv-prev-seg*sat(dot(uv-prev,seg)/max(.000001,dot(seg,seg)));
            float r=length(dist*vec2(aspect,1.));
            trail=max(trail,(1.-float(i)/13.)*(.67*bell(r*340.)+.32*bell(r*69.)));
            prev=next;
        }
    }
    return fish+neon(.5)*(.5*bell(body*.49)+trail);
}
void mainImage(out vec4 frag, in vec2 fc){
    vec2 uv=vec2(fc.x/iResolution.x,1.-fc.y/iResolution.y);
    float t=iTime;
    vec2 p=uv;
    if(style==1){
        float stutter=1.-smoothstep(.022,.13,abs(mod(t,10.4)-5.7));
        float row=rnd(floor(uv.y*89.)+floor(40.*t));
        p.x+=.018*stutter*step(.81,row)*(row-.86)*6.;
    }
    vec3 c=texture(iChannel1,p).rgb;
    vec2 texel=3.5/iResolution.xy;
    vec3 bloom=vec3(0.);
    for(int j=0;j<4;j++){
        float a=float(j)*2.39996;
        vec2 shift=vec2(cos(a),sin(a))*texel*(float(j)+.8);
        bloom+=max(texture(iChannel1,p+shift).rgb-.65,vec3(0.));
    }
    c+=bloom*(.065+.053*u_aesPulse);
    float outer=smoothstep(.13,.35,abs(uv.x-.5));
    if(style==2)c+=koi(uv,0.)+koi(uv,1.);
    for(int j=0;j<2;j++){
        float layer=float(j);
        vec2 cell=uv*vec2(7.+layer*4.,4.+layer*3.);
        cell.y-=t*(.26+.098*layer);
        cell.x+=.27*sin(cell.y*.62+t*.74)+.2*t;
        vec2 id=floor(cell);
        float seed=rnd(dot(id,vec2(29.,153.))+layer*37.);
        vec2 offset=fract(cell)-.5+vec2(rnd(seed)-.5,seed-.5)*.49;
        float rot=t*(.87+seed)+id.x;
        vec2 v=mat2(cos(rot),sin(rot),-sin(rot),cos(rot))*offset;
        vec2 leaf=v*vec2(10.,17.+18.*abs(sin(t*1.72+seed*9.)));
        float petal=length(leaf)+.12*sin(leaf.x*3.);
        float d=style==1?heart(floor(offset*105.)/8.):petal-.79;
        float light=(1.-smoothstep(-.22,.12,d))+.39*bell(max(d,0.)*1.9);
        vec3 hue=style<3?neon(.44+.21*seed)+vec3(.38,.22,.21):vec3(.95,.016,.075);
        c+=hue*light*outer*step(.61,seed)*(.69-.28*layer+.16*u_aesPulse);
    }
    if(style==1){
        vec2 q=(uv-vec2(.766,.21))*vec2(1.5,1.)/(.074+.014*u_aesPulse);
        float d=heart(floor(q*16.)/16.);
        c+=neon(.51-.42*q.x)*(.84*bell(d*12.)+.32*bell(d*4.));
    }
    c*=1.-.27*smoothstep(.39,.73,length(uv-.5));
    float shade=smoothstep(.52,.70,uv.y)*(1.-.67*smoothstep(.28,.50,abs(uv.x-.5)));
    c/=1.+shade*(.31+1.13*max(c.r,max(c.g,c.b)));
    frag=vec4(clamp(c,vec3(0.),vec3(1.))*u_fade,u_fade);
}

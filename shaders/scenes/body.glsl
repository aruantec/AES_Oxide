layout(location=0) in vec4 local;
layout(location=1) in vec3 normal;

float blinkAt(float offset){
    float d=mod(iTime,21.)-offset;
    return smoothstep(-.10,-.01,d)*(1.-smoothstep(.043,.195,d));
}
// Eyelids follow the slope of each lash line. Keep the glasses outside the
// socket untouched, and skip the hidden second eye on profile portraits.
vec3 eyelid(vec3 skin,vec2 p,vec4 socket,float blink){
    if(socket.z<1.)return skin;
    vec2 q=p-socket.xy;
    q.y-=q.x*socket.w;
    float u=q.x/socket.z;
    if(abs(u)>1.16 || abs(q.y)>19.)return skin;
    float curve=sqrt(max(0.,1.-u*u));
    float size=socket.z*(style==1?.17:.31);
    float top=-size*curve;
    float bottom=size*curve;
    float lash=mix(top,bottom,blink);
    float limit=1.-smoothstep(.82,1.11,abs(u));
    // Sample the skin below the socket only once per eye. Stretching a
    // line of pixels from the upper lashes leaves streaks on closed lids.
    vec3 shade=textureLod(iChannel1,(socket.xy+vec2(0.,size+7.))/vec2(1536.,1024.),0.).rgb;
    vec3 lid=mix(shade,style<3?vec3(.62,.27,.39):vec3(.55,.28,.27),.52);
    lid*=.69+.38*curve*bell((q.y+1.)/max(size,1.))+.11*u;
    float mask=limit*smoothstep(top-4.,top+1.,q.y)*(1.-smoothstep(lash-1.,lash+2.,q.y));
    skin=mix(skin,lid,mask*smoothstep(.02,.24,blink));
    skin=mix(skin,vec3(.063,.014,.047),limit*bell((q.y-lash)/2.3)*smoothstep(.0,.2,blink));
    float eyeLight=bell(length(q)/9.)*(1.-blink)*(.22+.35*u_aesPulse+.09*sin(iTime*2.3));
    return skin+eyeLight*(style<3?vec3(.33,.1,.42):vec3(1.,.012,.03));
}
void mainImage(out vec4 frag, in vec2 fc){
    vec2 p=local.xy;
    vec4 texel=texture(iChannel1,p/vec2(1536.,1024.));
    if(texel.a<.004){frag=vec4(0.);return;}
    float blink=blinkAt(2.62)+blinkAt(9.50)+blinkAt(16.93);
    vec3 c=eyelid(eyelid(texel.rgb,p,leftEye,blink),p,rightEye,blink);
    float x=p.x/1536.;
    float side=smoothstep(.36,.51,abs(x-.5));
    float rim=sat(3.*abs(normalize(normal).x)+side);
    float cloth=smoothstep(341.,527.,p.y);
    float magenta=sat((c.r+c.b-2.*c.g)*1.6);
    float cyan=sat((c.b-c.r)*2.);
    float shine=max(magenta,cyan);
    vec3 hue=neon(mix(.17,.68,smoothstep(.34,.66,x)));
    float energy=textureLod(iChannel0,vec2(mix(8.5,29.5,step(.51,x))/512.,.5),0.).r;
    if(style<3){
        float face=bell((p.x-832.)/179.)*bell((p.y-263.)/137.);
        float weight=shine*useCover()*(1.-face)*.87;
        c=mix(c,(hue*.86+.17)*max(c.r,max(c.b,c.g)),weight);
    }
    c+=hue*(.06+energy*.14+.1*u_aesPulse)*(.4+.6*cloth)*rim*(.25+shine);
    c+=hue*cloth*shine*(.025+.075*u_aesHigh);
    frag=vec4(c,texel.a);
}

layout(location=0) in vec4 local;
layout(location=1) in vec3 normal;
#define t iTime
const vec2 res=vec2(1672.,941.);
float sat(float v){return clamp(v,0.,1.);}
float blinkAt(float tm){
    // AES time keeps running across tracks and shader selections.
    // Loop only the blink schedule so the gaze stays continuous.
    float d=mod(t,20.)-tm;
    return smoothstep(-.098,-.006,d)*(1.-smoothstep(.032,.187,d));
}
float pulse(float d,float w){return exp(-d*d/(w*w));}
vec3 lid(vec3 skin,vec2 p,float blink){
    float u=p.x/31.;
    float mound=sqrt(max(0.,1.-u*u));
    float top=-12.5*mound;
    float bottom=10.4*mound;
    float lash=mix(top,bottom,blink);
    float belt=(1.-smoothstep(.83,1.08,abs(u)))*smoothstep(top-4.,top+1.,p.y)*(1.-smoothstep(lash-1.,lash+.85,p.y));
    vec3 colour=mix(vec3(.085,.04,.108),vec3(.29,.156,.23),sat((p.y-top)/24.))*mound;
    colour+=vec3(.055,.014,.052)*pulse(p.y-lash+6.,3.8)*mound;
    skin=mix(skin,colour,belt*smoothstep(0.,.26,blink));
    skin=mix(skin,vec3(.019,.009,.038),pulse(p.y-lash,2.2)*smoothstep(0.,.15,blink)*(1.-smoothstep(.86,1.13,abs(u))));
    return skin;
}
void mainImage(out vec4 frag, in vec2 fc){
    vec3 energy=vec3(u_aesPulse,u_aesMid,u_aesHigh);
    vec2 p=local.xy;
    float part=local.w;
    vec2 d=p-vec2(904.,353.);
    vec2 a=p-vec2(775.5,353.);
    // Leave 6 to 7.28 seconds between blinks, including across the loop.
    float blink=blinkAt(1.55)+blinkAt(8.27)+blinkAt(14.27);
    float glint=.5+.5*sin(t*3.);
    // Use the exposed eye for both sockets. Move the gaze in screen
    // space before mirroring so both pupils track in the same direction.
    float natural=pulse(min(length(a),length(d)),14.);
    float shift=1.4*tanh(4.*sin(1.7*t))-.55*sin(t*4.);
    vec2 eye=p+vec2(shift*natural,0.);
    vec3 c=texture(iChannel1,eye/res).rgb;
    if(part>2.5){
        // The portrait also has a printed monocle and a fine streak across
        // the fringe. Blend at the brow, nose bridge and respirator seams.
        float socket=smoothstep(841.,853.,p.x)*(1.-smoothstep(945.,961.,p.x))
                    *smoothstep(280.,310.,p.y)*(1.-smoothstep(402.,419.,p.y));
        if(p.x>935. && abs(p.y-356.)<10.){
            // Sample along the diagonal strands on either side of the streak.
            float slope=mix(.68,-.22,smoothstep(990.,1026.,p.x));
            float u=(p.y-347.)/18.;
            vec3 above=textureLod(iChannel1,vec2(p.x-18.*u*slope,347.)/res,0.).rgb;
            vec3 below=textureLod(iChannel1,vec2(p.x+18.*(1.-u)*slope,365.)/res,0.).rgb;
            c=mix(c,mix(above,below,sat(u)),1.-smoothstep(4.,9.,abs(p.y-356.)));
        }
        vec3 other=textureLod(iChannel1,vec2(1679.5-eye.x,eye.y)/res,0.).rgb;
        float shade=smoothstep(-21.,54.,d.x);
        other*=mix(vec3(.94,.91,.98),vec3(.54,.44,.60),shade);
        // Follow the diagonal fringe over the brow, preserving its shadow.
        float fringe=p.x-(893.+.80*(p.y-300.));
        float brow=smoothstep(-10.,10.,fringe)*(1.-smoothstep(302.,333.,p.y));
        other=mix(other,vec3(.035,.025,.073),brow);
        other*=1.-.7*pulse(fringe+19.,1.4)*(1.-smoothstep(289.,329.,p.y));
        c=mix(c,other,socket);
        // Keep the tiny cyan markings at the old lens edge out of the
        // new rim light, without desaturating the iris.
        if(p.x>936. && p.x<981. && abs(d.y)<58.){
            float ink=max(0.,c.g-c.r);
            c.gb=max(vec2(0.),c.gb-ink*vec2(1.,1.16));
        }
        c=lid(c,vec2(a.x,a.y-.233*a.x),blink);
        c=lid(c,vec2(d.x,d.y+.233*d.x),blink);
        c+=vec3(.28,.11,.44)*natural*(1.-blink)*(.15+glint*.25);
        c+=vec3(.96,.15,.87)*(.1+.41*energy.x)*pulse(length(p-vec2(842.,485.)),18.);
        for(int i=-1;i<=1;i+=2){
            vec2 off=p-vec2(840.+i*104.,469.);
            float rad=length(vec2(off.x+.44*i*off.y,off.y*.7));
            c+=vec3(.89,.018,.56)*(.14+.24*energy.x)*pulse(rad-27.,4.);
        }
    }
    float light=dot(normalize(normal),normalize(vec3(-.72,.27,.39)));
    c+=c*vec3(.09,.19,.28)*max(light,0.)*(.23+energy.x);
    c+=c*vec3(.26,.06,.22)*max(-light,0.)*(.42+energy.y);
    // Use the untinted rim for coverage. A deep blue tint must not cut
    // holes in the silhouette when the red and green channels go dark.
    float border=min(local.z,1.-local.z);
    float alpha=smoothstep(0.,1.3*fwidth(local.z),border);
    if(part>2.5){
        float edge=1.-smoothstep(.005,.11,border);
        float hair=(1.-smoothstep(268.,321.,p.y));
        if(part>3.5)edge=1.;
        float lit=smoothstep(.095,.38,max(c.r,c.g));
        if(part>3.5){
            // Distinguish the backlit strands from the original skyline
            // before applying the live palette. Preserve fine, dim tips.
            float pigment=p.x<836. ? c.g-c.r : c.r-c.g;
            lit=smoothstep(.048,.22,pigment);
        }
        alpha*=mix(1.,lit,edge*max(hair,step(3.5,part)));
    }

    // Sample the light past the silhouette, including for the recessed
    // neck where the nearest bars are hidden behind the raised collar.
    float screenX=fc.x/iResolution.x;
    float rightSide=step(.5,screenX);
    float sideX=abs(p.x-836.);
    float x=2.*min(screenX,1.-screenX);
    float outside=1.-2.*(308.+33.*smoothstep(235.,641.,p.y))*iResolution.y/(941.*iResolution.x);
    if(rightSide>.5 || part>2.5)x=min(x,max(.075,outside));
    float band=clamp((.95-.975*x)*41.,.5,38.5);
    float nearBand=texture(iChannel0,vec2(band/512.,.5)).r;
    float spill=texture(iChannel0,vec2((band+2.)/512.,.5)).r;
    vec3 hue=mix(spectralColor(x,rightSide),spectralColor(x-.062,rightSide),.32);
    float power=.08+.36*nearBand+.15*spill+.17*energy.x;
    float shoulder=smoothstep(136.,284.,sideX)*smoothstep(545.,618.,p.y)*(1.-smoothstep(677.,842.,p.y));
    float specular=smoothstep(.04,.44,max(c.r,max(c.b,c.g)));
    float facing=clamp(dot(normalize(normal),normalize(vec3(rightSide*2.-1.,1.,.34))),0.,1.);
    float incidence=.08+.32*facing+.65*specular;
    if(rightSide>.5){
        // Replace the baked magenta key light while keeping white glints
        // and the original strand and fabric detail. Keep skin in shadow.
        float rim=smoothstep(862.,963.,p.x);
        float fringe=(1.-smoothstep(188.,311.,p.y))*smoothstep(825.,938.,p.x);
        float coat=smoothstep(490.,562.,p.y)*smoothstep(866.,941.,p.x);
        float exposure=max(max(fringe,coat),rim);
        float peak=max(c.r,c.b);
        float magenta=smoothstep(.012,.11,min(c.r,c.b)-c.g);
        float reflected=exposure*magenta*max(0.,peak-c.g);
        vec3 base=min(c,vec3(c.g));
        c=mix(c,base,exposure*magenta)+hue*reflected*(.86+.44*power);
        float neck=smoothstep(509.,562.,p.y)*(1.-smoothstep(648.,704.,p.y))
                  *smoothstep(836.,882.,p.x)*(1.-smoothstep(890.,982.,p.x));
        c+=hue*power*(.15*neck+exposure*(.026+.13*specular)*(.5+facing));
    }else if(part>2.5){
        // Isolate the cyan key light in the left locks, including the
        // flyaways. Feather it out before the forehead, ear and mask.
        float hairline=1.-smoothstep(696.,726.,p.x)*smoothstep(161.,228.,p.y);
        float hair=part>3.5 ? 1. : hairline*(1.-smoothstep(295.,319.,p.y));
        float cyan=max(c.g,c.b)-c.r;
        float amount=hair*smoothstep(.04,.18,cyan)*(1.-smoothstep(720.,836.,p.x));
        vec3 neutral=min(c,vec3(c.r));
        c=mix(c,neutral+hue*cyan*(.86+.44*power),amount);
    }
    c+=hue*power*shoulder*incidence*(1.-.6*clamp(c,0.,1.));
    frag=vec4(c,alpha);
}

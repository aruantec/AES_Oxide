// NV097 single-stage color, P8 and packed 32-bit textures. Xbox addresses
// here are offsets into the immutable upload for this particular DMA batch.
@group(0) @binding(0) var<storage, read> pixels: array<u32>;
struct Varyings {
    @builtin(position) pos: vec4f,
    @location(0) uvw: vec3f,
    @location(1) diffuse: vec4f,
    @location(2) @interpolate(flat) tex: vec4u,
    @location(3) @interpolate(flat) params: vec2u,
    @location(4) uv0: vec4f,
    @location(5) uv1: vec4f,
    @location(6) uv2: vec4f,
    @location(7) uv3: vec4f,
}
@vertex fn vertex(@location(0) xy:vec3f, @location(1) uvw:vec3f,
                  @location(2) diffuse:vec4f, @location(3) tex:vec4u,
                  @location(4) params:vec2u) -> Varyings {
    var out: Varyings;
    out.pos=vec4f(xy,1);
    out.uvw=uvw;
    out.diffuse=diffuse;
    out.tex=tex;
    out.params=params;
    if (params.x&131072u)!=0u {
        out.uv0=vector_at(tex.y)*uvw.z;
        out.uv1=vector_at(tex.y+4u)*uvw.z;
        out.uv2=vector_at(tex.y+8u)*uvw.z;
        out.uv3=vector_at(tex.y+12u)*uvw.z;
    }
    return out;
}
fn vector_at(i:u32) -> vec4f {
    return bitcast<vec4f>(vec4u(pixels[i],pixels[i+1u],pixels[i+2u],pixels[i+3u]));
}
fn spread(i:u32) -> u32 {
    var x=(i|(i<<8u))&0xff00ffu;
    x=(x|(x<<4u))&0xf0f0f0fu;
    x=(x|(x<<2u))&0x33333333u;
    return (x|(x<<1u))&0x55555555u;
}
fn unpack565(bits:u32)->vec3f {
    return vec3f(vec3u((bits>>11u)&31u,(bits>>5u)&63u,bits&31u))/vec3f(31,63,31);
}
// BC1, BC2 and BC3 share the color selector plane. The alpha selector
// stream in BC3 crosses a 32-bit boundary at texel five.
fn block_texel(base:u32,kind:u32,size:vec2u,c:vec2u)->vec4f {
    let n=(c.y&3u)*4u+(c.x&3u);
    let stride=select(4u,2u,kind==12u);
    let at=base+((c.y>>2u)*((size.x+3u)>>2u)+(c.x>>2u))*stride;
    let endpoints=pixels[at+stride-2u];
    let a=endpoints&65535u;
    let b=endpoints>>16u;
    let selector=(pixels[at+stride-1u]>>(n*2u))&3u;
    let cutout=kind==12u && a<=b;
    if cutout && selector==3u {return vec4f(0.);}
    var f=f32(selector);
    if selector>=2u {f=select((f-1.)/3.,0.5,cutout);}
    let rgb=mix(unpack565(a),unpack565(b),f);
    var alpha=1.;
    if kind==14u {
        alpha=f32((pixels[at+n/8u]>>(4u*(n&7u)))&15u)/15.;
    } else if kind==15u {
        let lo=pixels[at];
        let hi=pixels[at+1u];
        let l=f32(lo&255u);
        let r=f32((lo>>8u)&255u);
        let index=select((lo>>16u)|(hi<<16u),hi>>16u,n*3u>=32u);
        let t=(index>>((n*3u)&31u))&7u;
        if t<2u {alpha=select(l,r,t==1u)/255.;}
        else if l<=r && t>=6u {alpha=select(0.,1.,t==7u);}
        else {alpha=mix(l,r,f32(t-1u)/select(5.,7.,l>r))/255.;}
    }
    return vec4f(rgb,alpha);
}
fn fetch(t:vec4u, mode:u32, uv:vec2f) -> vec4f {
    let size=vec2u(t.z&65535u,t.z>>16u);
    let kind=mode&255u;
    var index=0u;
    if t.w!=0u {
        let c=min(vec2u(max(uv,vec2f(0))),size-1u);
        if kind==36u || kind==37u {
            let pair=pixels[t.x+c.y*t.w+c.x/2u];
            let flip=select(0u,8u,kind==37u);
            let y=(f32((pair>>((c.x&1u)*16u+flip))&255u)-16.)*1.16438;
            let cb=f32((pair>>(8u-flip))&255u)-128.;
            let cr=f32((pair>>(24u-flip))&255u)-128.;
            return vec4f(saturate(vec3f(y+1.59603*cr,y-0.39176*cb-0.81297*cr,y+2.01723*cb)/255.),1.);
        }
        index=c.y*t.w+c.x;
    } else {
        if (((mode&2048u)!=0u && (uv.x<0. || uv.x>1.)) || ((mode&4096u)!=0u && (uv.y<0. || uv.y>1.))) {return vec4f(0);}
        let norm=select(fract(uv),saturate(uv),(vec2u(mode)&vec2u(256,512))!=vec2u(0));
        let c=min(vec2u(norm*vec2f(size)),size-1u);
        if kind==12u || kind==14u || kind==15u {return block_texel(t.x,kind,size,c);}
        let side=min(size.x,size.y);
        let lo=side-1u;
        index=(spread(c.x&lo)|(spread(c.y&lo)<<1u))+((c.x|c.y)&(~lo))*side;
    }
    var word=0u;
    if kind>=2u && kind<=5u {
        let v=(pixels[t.x+(index>>1u)]>>((index&1u)*16u))&65535u;
        if kind==4u {return vec4f(vec4u((v>>8u)&15u,(v>>4u)&15u,v&15u,v>>12u))/15.;}
        if kind==5u {return vec4f(vec4u(v>>11u,(v>>5u)&63u,v&31u,1u))/vec4f(31,63,31,1);}
        let rgb=vec3f(vec3u((v>>10u)&31u,(v>>5u)&31u,v&31u))/31.;
        return vec4f(rgb,select(0.,1.,kind==3u || v>=32768u));
    }
    if kind==25u {
        let mask=pixels[t.x+(index>>2u)]>>((index&3u)*8u);
        return vec4f(1,1,1,f32(mask&255u)/255.);
    }
    if kind==11u {
        let packed=pixels[t.x+(index>>2u)];
        word=pixels[t.y+((packed>>((index&3u)*8u))&255u)];
    } else {
        word=pixels[t.x+index];
        if kind==7u || kind==30u {word|=0xff000000u;}
    }
    return unpack4x8unorm(word).bgra;
}
// Interpolate decoded samples, including palette entries. Wrapping and
// transparent borders apply to the individual taps, not their average.
fn filtered(t:vec4u,mode:u32,uv:vec2f,linear:bool) -> vec4f {
    if !linear {return fetch(t,mode,uv);}
    let extent=select(vec2f(1.),vec2f(vec2u(t.z&65535u,t.z>>16u)),t.w==0u);
    let xy=uv*extent-0.5;
    let a=(floor(xy)+0.5)/extent;
    let b=a+1./extent;
    let w=fract(xy);
    return mix(mix(fetch(t,mode,a),fetch(t,mode,vec2f(b.x,a.y)),w.x),
               mix(fetch(t,mode,vec2f(a.x,b.y)),fetch(t,mode,b),w.x),w.y);
}
@fragment fn fragment(v:Varyings) -> @location(0) vec4f {
    let mode=v.params.x;
    var color=v.diffuse;
    if (mode&131072u)!=0u {
        color=light_surface(v);
    } else if (mode&255u)!=0u {
        let texel=filtered(v.tex,mode,v.uvw.xy/v.uvw.z,(mode&262144u)!=0u);
        color=select(texel,texel*v.diffuse,(mode&1024u)!=0u);
        if (mode&8192u)!=0u { color=vec4f(v.diffuse.rgb,color.a); }
        if (mode&16384u)!=0u { color=vec4f(texel.rgb*v.diffuse.rgb,color.a); }
        if (mode&32768u)!=0u { color.a=v.diffuse.a; }
        if (mode&65536u)!=0u { color.a=texel.a*v.diffuse.a; }
    }
    let a=u32(round(color.a*255.));
    let r=v.params.y>>8u;
    let f=v.params.y&7u;
    if f==0u || (f==1u && a>=r) || (f==2u && a!=r) || (f==3u && a>r)
        || (f==4u && a<=r) || (f==5u && a==r) || (f==6u && a<r) {discard;}
    return color;
}

@vertex fn shadow_position(@location(0) pos:vec3f) -> @builtin(position) vec4f {
    return vec4f(pos,1.);
}

// A render pass can be split by a CPU write or DMA boundary. Restore the
// existing packed D24S8 plane without overwriting the guest stencil byte.
@vertex fn plane(@builtin(vertex_index) n:u32) -> @builtin(position) vec4f {
    return vec4f(f32(n&1u)*4.-1., f32(n>>1u)*4.-1.,0.,1.);
}
@fragment fn restore(@builtin(position) p:vec4f) -> @builtin(frag_depth) f32 {
    let i=1u+u32(p.x)+(u32(p.y)-(pixels[0]>>16u))*(pixels[0]&65535u);
    return f32(pixels[i]>>8u)/16777215.;
}

@group(0) @binding(1) var depth_image: texture_depth_2d;
@group(0) @binding(2) var<storage, read_write> packed_depth: array<u32>;
@compute @workgroup_size(16,8)
fn pack_depth(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(depth_image);
    let coord=id.xy+vec2u(0,pixels[0]>>16u);
    if any(coord>=size) { return; }
    let i = id.y*size.x+id.x;
    let z = textureLoad(depth_image,vec2i(coord),0);
    packed_depth[i] = (u32(round(z*16777215.))<<8u) | (pixels[i+1u]&255u);
}

// Stage descriptors contain the image offset, dimensions and sampler bits.
fn image_at(i:u32, uv:vec2f) -> vec4f {
    let info=pixels[i+2u];
    let size=pixels[i+1u];
    if (info&255u)==19u {
        let c=min(vec2u(max(uv,vec2f(0))),vec2u(size&65535u,size>>16u)-1u);
        let addr=c.y*(info>>16u)+c.x;
        let byte=pixels[pixels[i]+(addr>>2u)]>>((addr&3u)*8u);
        return vec4f(f32(byte&255u)/255.);
    }
    return filtered(vec4u(pixels[i],0u,size,0u),info,uv,(info&1024u)!=0u);
}
fn cube_direction(i:u32, d:vec3f) -> vec3f {
    let a=abs(d);
    let scale=max(max(a.x,a.y),a.z);
    if scale==0. {return vec3f(0);}
    var face=0u;
    var uv=vec2f(0);
    if a.x==scale {
        face=select(1u,0u,d.x>=0.);
        uv=vec2f(select(d.z,-d.z,d.x>=0.),-d.y);
    } else if a.y==scale {
        face=select(3u,2u,d.y>=0.);
        uv=vec2f(d.x,select(-d.z,d.z,d.y>=0.));
    } else {
        face=select(5u,4u,d.z>=0.);
        uv=vec2f(select(-d.x,d.x,d.z>=0.),-d.y);
    }
    let size=pixels[i+1u];
    let side=size&65535u;
    let base=pixels[i]+face*((side*side+31u)&~31u);
    let info=pixels[i+2u];
    let texel=filtered(vec4u(base,0u,size,0u),info,uv*(0.5/scale)+0.5,(info&1024u)!=0u);
    return texel.rgb*2.-1.;
}
fn rgb_at(i:u32) -> vec4f {return unpack4x8unorm(pixels[i]).bgra;}
fn compare_shadow(base:u32,pitch:u32,c:vec2u,op:u32,z:f32) -> f32 {
    let addr=c.y*pitch+c.x*2u;
    let sample=f32((pixels[base+(addr>>2u)]>>((addr&2u)*8u))&65535u);
    return select(0.,1., op==7u || (op==1u && sample<z) || (op==2u && sample==z)
        || (op==3u && sample<=z) || (op==4u && sample>z)
        || (op==5u && sample!=z) || (op==6u && sample>=z));
}
fn projected_light(i:u32, coord:vec4f, flags:u32) -> f32 {
    if coord.w<=0. { return 0.; }
    let p=coord.xyz/coord.w;
    let info=pixels[i+2u];
    if (info&255u)!=48u {return image_at(i,p.xy).r;}
    let sz=pixels[i+1u];
    let size=vec2u(sz&65535u,sz>>16u);
    if any(p.xy<vec2f(0)) || any(p.xy>=vec2f(size)) {return 0.;}
    let op=flags&7u;
    let base=pixels[i];
    let pitch=info>>16u;
    if (flags&256u)==0u {return compare_shadow(base,pitch,vec2u(p.xy),op,p.z);}
    // Percentage-closer filtering interpolates comparison results, not Z.
    let xy=p.xy-0.5;
    let a=vec2u(max(xy,vec2f(0)));
    let b=min(vec2u(xy+1.),size-1u);
    let uv=fract(xy);
    return mix(mix(compare_shadow(base,pitch,a,op,p.z),
                   compare_shadow(base,pitch,vec2u(b.x,a.y),op,p.z),uv.x),
               mix(compare_shadow(base,pitch,vec2u(a.x,b.y),op,p.z),
                   compare_shadow(base,pitch,b,op,p.z),uv.x),uv.y);
}
fn light_surface(v:Varyings) -> vec4f {
    let k=v.tex.x;
    let t=k+18u;
    let chain=pixels[k];
    let inv=1./v.uvw.z;
    if chain==4u {
        let d=v.uv0.xyz*(2.*inv)-1.;
        let f=saturate(1.-dot(d,d));
        return vec4f(v.diffuse.rgb*(f*f),1);
    }
    if chain==99u {
        let d=saturate(dot(cube_direction(t,v.uv0.xyz),cube_direction(t+3u,v.uv1.xyz)));
        return vec4f(saturate(rgb_at(k+5u).rgb*(d*(2.-d))+rgb_at(k+6u).rgb),rgb_at(k+7u).a);
    }
    if chain==0x8421u {
        let sum=image_at(t+3u,v.uv1.xy*inv).a+image_at(t+6u,v.uv2.xy*inv).a+image_at(t+9u,v.uv3.xy*inv).a;
        return vec4f(image_at(t,v.uv0.xy*inv).rgb*(saturate(sum)*rgb_at(k+4u).rgb)+rgb_at(k+6u).rgb,1);
    }
    var n=rgb_at(k+2u).rgb;
    var stage=6u;
    if chain==0x10c61u {
        n=image_at(t,v.uv0.xy*inv).rgb*2.-1.;
        stage=5u;
    }
    let d=saturate(dot(n,cube_direction(t+3u,v.uv1.xyz)));
    var h=saturate(dot(n,cube_direction(t+6u,v.uv2.xyz)));
    h=h*h;
    h=h*h;
    h=h*h;
    if stage==6u {h=h*h;}
    let lit=saturate(saturate(rgb_at(k+2u+stage).rgb*d+rgb_at(k+10u+stage).rgb*h)*v.diffuse.rgb+rgb_at(k+3u+stage).rgb);
    let light=projected_light(t+9u,v.uv3,pixels[k+30u]);
    return vec4f(lit*(rgb_at(k+1u).rgb+light),1.);
}

// Guest render targets have interleaved X/Y bits up to the smaller axis.
fn morton(c:vec2u, size:vec2u) -> u32 {
    let side=min(size.x,size.y);
    let lo=side-1u;
    return (spread(c.x&lo)|(spread(c.y&lo)<<1u))+((c.x|c.y)&(~lo))*side;
}
struct TileSample {
    @location(0) color: vec4f,
    @builtin(frag_depth) z:f32,
}
@fragment fn restore_tiles(@builtin(position) p:vec4f) -> TileSample {
    let sz=vec2u(pixels[0]&65535u,pixels[0]>>16u);
    let i=1u+morton(vec2u(p.xy),sz);
    return TileSample(unpack4x8unorm(pixels[i+sz.x*sz.y]).bgra,f32(pixels[i]>>8u)/16777215.);
}
@group(0) @binding(3) var color_image:texture_2d<f32>;
@compute @workgroup_size(16,8)
fn store_tiles(@builtin(global_invocation_id) id:vec3u) {
    let size=textureDimensions(depth_image);
    if any(id.xy>=size) {return;}
    let i=morton(id.xy,size);
    let z=textureLoad(depth_image,vec2i(id.xy),0);
    packed_depth[i]=pack4x8unorm(textureLoad(color_image,vec2i(id.xy),0).bgra);
    packed_depth[i+size.x*size.y]=(u32(round(z*16777215.))<<8u)|(pixels[1u+i]&255u);
}

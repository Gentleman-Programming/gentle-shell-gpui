// One sweeping outer rim; the short attachment sits off-centre.
const blade = path().moveTo(-.48,.81)
  .curveTo(-.65,.73,-.56,.51,-.71,.28)
  .curveTo(-.98,-.10,-1.02,-.36,-.79,-.56)
  .curveTo(-.42,-.89,.38,-1.02,.75,-.78)
  .curveTo(1.05,-.58,.88,-.04,.60,.28)
  .curveTo(.35,.56,-.08,.88,-.36,.84)
  .quadTo(-.44,.84,-.48,.81).close();
// A rolled side catches the light, away from the crown.
const curl = path().moveTo(.75,-.78)
  .curveTo(1.05,-.58,.88,-.04,.60,.28)
  .quadTo(.40,.50,.16,.63)
  .curveTo(.53,.21,.76,-.22,.75,-.78).close();
// A folded petal viewed side-on: the two rims meet at different heights.
const folded = path().moveTo(-.92,-.34)
  .quadTo(-.43,.04,.62,-.51).quadTo(.89,-.59,.88,-.44)
  .curveTo(.66,.09,.13,.52,-.30,.48).quadTo(-.69,.44,-.92,-.34).close();
const lip = path().moveTo(-.92,-.34).quadTo(-.43,.04,.62,-.51)
  .quadTo(.89,-.59,.88,-.44).quadTo(.04,.04,-.42,-.01).quadTo(-.76,-.07,-.92,-.34).close();
const shades = [['#b41b3c','#4d091a','#ca3046'],['#d41d3c','#640d25','#e83b49'],['#ee2f4d','#710e29','#fa5360']];
const pinkShades = [['#a95878','#542a40','#bd728e'],['#dc759e','#833e60','#f195b5'],['#f5a1be','#9c4a71','#ffd0df']];
const rain = Array.from({length:84}, (_,i)=>{
  const layer=i<40?0:i<72?1:2, local=i-[0,40,72][layer];
  const lanes=[8,8,6][layer], rows=[5,4,2][layer], lane=local%lanes;
  // Stagger arrivals within each lane; vary the drift without bunching over time.
  const x=(lane+.12+.76*hash(i,72))/lanes;
  const y=((Math.floor(local/lanes)+hash(lane,layer,81)+.4*hash(i,13))/rows)%1;
  return {layer, folded:hash(i,94)<.43, x, y,
    r:[5,11,16.5][layer]*(.84+.52*hash(i,22)), v:[26,41,57][layer]*(.82+.42*hash(lane,layer,33)),
    phase:hash(i,5)*6.283, roll:.66+.67*hash(i,6), tilt:hash(i,7)*2.8-1.4};
});
SCENES['rosefall'] = {draw(g,t){
  const W=g.width,H=g.height, span=H+88, factor=Math.max(.65,Math.min(1.2,H/800));
  const palette = g.theme.accent.toLowerCase()==='#f4a1b5' ? pinkShades : shades;
  for (const p of rain) {
    const a=t*p.roll*.80+p.phase, y=(p.y*span+t*p.v*factor)%span-44;
    const x=p.x*W+factor*(18*Math.sin(a*.86)+10*Math.sin(t*.31+p.phase));
    const turn=Math.cos(a), scale=p.r*factor, c=palette[p.layer];
    g.save(); g.translate(x,y);
    g.rotate(p.tilt+.36*a+.53*Math.sin(a*.72));
    g.scale(scale,scale*(.15+.85*turn*turn));
    const alpha=[.58,.85,.96][p.layer];
    const face=p.folded?folded:blade;
    if(p.layer) face.fillGradient(145+85*turn,c[0],c[1],alpha*(.90+.10*turn));
    else face.fill(c[0],alpha*(.70+.15*turn));
    if(p.layer) (p.folded?lip:curl).fill(c[2],alpha*(.49+.30*turn));
    g.restore();
  }
}};

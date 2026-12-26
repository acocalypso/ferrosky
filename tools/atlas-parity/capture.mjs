// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Run from the repository root with the pinned, unmodified MIT reference.
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { projectEquatorial, alignViewToHorizon } from '../../reference/celestia_atlas/src/core/projection.js';
const revision = '679cb16d0e1d177ccf830db543d1245047f0674e';
if (execFileSync('git',['-C','reference/celestia_atlas','rev-parse','HEAD'],{encoding:'utf8'}).trim() !== revision)
  throw new Error('Check out Celestia Atlas ' + revision);
const scenes = Array.from({length:50},(_,i)=>{
  const [width,height] = [[480,270],[270,480],[400,400],[540,360],[360,540]][i%5];
  const [latitudeDeg,longitudeDeg] = [[52.52,13.405],[-33.87,151.21],[0,0],[64.15,-21.94],[-24.63,-70.40]][i%5];
  const observer={latitudeDeg,longitudeDeg,elevationM:100};
  const at=Date.UTC(2026,0,1,1)+i*173503000;
  const [raDeg,decDeg]=[[83.81866666666664,-5.389666666666667],[10.6847,41.269],[359.999,0],[0.001,89.8],[180,-89.5],[266.4,-29],[201.365,-43],[55,24],[56,-5],[310,44]][i%10];
  const fovDeg=[0.35,2,12,35,65,112,150][i%7];
  const center={raDeg,decDeg,frame:'J2000'};
  const raw={center,fovDeg,rotationDeg:(i*137)%360,mirrorX:i%2===0};
  const aligned=i%3===0;
  const view=aligned?alignViewToHorizon(raw,observer,at):raw;
  const objects=[];
  for(let n=0;n<32;n++){
    const label='S'+n;
    const a=2.39996323*n;
    const r=fovDeg*Math.sqrt(n/32)*0.55;
    const point={raDeg:(raDeg+r*Math.cos(a)+360)%360,decDeg:Math.min(89.999,Math.max(-89.999,decDeg+r*Math.sin(a))),frame:center.frame};
    const xy=projectEquatorial(point,view,width,height);
    if(xy && xy.x>=0 && xy.y>=0 && xy.x<width && xy.y<height)
      objects.push([label,point.raDeg,point.decDeg,xy.x,xy.y]);
  }
  return {id:i,width,height,at,latitudeDeg,longitudeDeg,raDeg,decDeg,fovDeg,aligned,rotation:view.rotationDeg,mirror:view.mirrorX,objects};
});
writeFileSync(new URL('./scenes.json',import.meta.url), '[\n'+scenes.map(scene=>JSON.stringify(scene)).join(',\n')+'\n]\n');
console.log(scenes.length,scenes.reduce((n,s)=>n+s.objects.length,0));

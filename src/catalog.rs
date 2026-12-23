// Build folder paths and searchable text once per data refresh, never per keystroke.
use crate::{Item,Remote};
use std::collections::{HashMap,HashSet};

#[derive(Default)]
pub struct Catalog {
    pub items:Vec<Item>,
    pub paths:Vec<String>,
    pub folded:HashSet<i64>,
    pub depth:Vec<usize>,
    pub total:usize,
    by_id:HashMap<i64,usize>,
    text:Vec<String>,
    tree:Vec<usize>,
    // All rows in tree order, also those in closed folders.
    order:Vec<usize>,
}
impl Catalog {
    pub fn new(items:Vec<Item>,folded:HashSet<i64>)->Self{
        let mut children:HashMap<Option<i64>,Vec<usize>>=HashMap::new();
        let mut by_id=HashMap::new();
        let mut total=0;
        for (i,x) in items.iter().enumerate(){
            by_id.insert(x.id,i);
            children.entry(x.parent).or_default().push(i);
            total+=usize::from(x.remote.is_some());
        }
        let mut paths=vec![String::new();items.len()];
        let mut depth=vec![0;items.len()];
        let mut tree=vec![];
        let mut order=Vec::with_capacity(items.len());
        let mut stack=vec![(None::<usize>,0usize,true)];
        while let Some((parent,level,shown))=stack.pop(){
            if let Some(i)=parent {
                let x=&items[i];
                depth[i]=level-1;
                paths[i]=match x.parent.and_then(|id|by_id.get(&id)){
                    Some(&p)=>format!("{} / {}",paths[p],x.name),
                    None=>x.name.clone()
                };
                order.push(i);
                if shown {tree.push(i);}
            }
            let key=parent.map(|i|items[i].id);
            let visible=shown && !key.is_some_and(|id|folded.contains(&id));
            if let Some(kids)=children.remove(&key){
                stack.extend(kids.into_iter().rev().map(|i|(Some(i),level+1,visible)));
            }
        }
        let text=items.iter().enumerate().map(|(i,x)|{
            if paths[i].is_empty(){paths[i]=x.name.clone();}
            format!("{} {}",paths[i],x.remote.as_ref().map(Remote::title).unwrap_or_default()).to_lowercase()
        }).collect();
        // A damaged database can hold rows outside the tree. A search still finds them.
        let mut reached=vec![false;items.len()];
        for &i in &order {reached[i]=true;}
        order.extend((0..items.len()).filter(|&i|!reached[i]));
        Self{items,paths,depth,total,by_id,text,tree,order,folded}
    }
    // Leave out what is inside the closed folders. The rows are in tree order.
    pub fn collapse(&self,rows:&mut Vec<usize>,closed:&HashSet<i64>) {
        let mut below=None;
        rows.retain(|&i|{
            if below.is_some_and(|level|self.depth[i]>level) {return false;}
            below=closed.contains(&self.items[i].id).then_some(self.depth[i]);
            true
        });
    }
    pub fn filter(&self,q:&str,stars:bool,recent:Option<&[i64]>)->Vec<usize>{
        let q=q.trim().to_lowercase();
        if let Some(ids)=recent {
            return ids.iter().filter_map(|id|self.by_id.get(id).copied())
                .filter(|&i|self.text[i].contains(&q)).collect()
        }
        if q.is_empty() && !stars {return self.tree.clone()}
        if stars {return (0..self.items.len()).filter(|&i|self.items[i].favorite && self.text[i].contains(&q)).collect()}
        // Keep the folders above each match, so the results stay a tree.
        let mut keep=vec![false;self.items.len()];
        for i in (0..self.items.len()).filter(|&i|self.text[i].contains(&q)) {
            let mut next=Some(i);
            while let Some(row)=next.filter(|&row|!keep[row]) {
                keep[row]=true;
                next=self.items[row].parent.and_then(|id|self.by_id.get(&id).copied());
            }
        }
        self.order.iter().copied().filter(|&i|keep[i]).collect()
    }
}

#[test]
fn search_nested_and_folded(){
    for count in [1000,3000,10000]{
        let mut items=vec![Item{id:1,parent:None,name:"Ops".into(),favorite:false,remote:None}];
        for i in 0..count {
            items.push(Item{id:i+2,parent:Some(1),name:format!("Host {i}"),favorite:i==0,
                remote:Some(Remote::parse("lab.test","22").unwrap())});
        }
        let c=Catalog::new(items,HashSet::from([1]));
        assert_eq!(c.filter("",false,None),vec![0]);
        assert_eq!(c.filter("OPS / host",true,None),vec![1]);
        assert_eq!(c.filter("lab",false,Some(&[3,2])),vec![2,1]);
        let now=std::time::Instant::now();
        for _ in 0..100 {assert_eq!(c.filter("HOST",false,None).len(),count as usize+1);}
        eprintln!("{count} profiles · average filter {:?}",now.elapsed()/100);
    }
}

#[test]
fn search_keeps_the_tree(){
    let row=|id,parent,name:&str,host:Option<&str>|Item{id,parent,name:name.into(),favorite:false,remote:host.map(|h|Remote::parse(h,"").unwrap())};
    // The database order differs from the order in the tree.
    let c=Catalog::new(vec![row(1,None,"Sites",None),row(2,None,"SSH",None),row(3,Some(2),"gate",Some("gw.lan")),
        row(4,Some(1),"Lab",None),row(5,Some(4),"db",Some("gw.lab")),row(6,Some(4),"web",Some("web.lab")),row(7,Some(1),"Old",None),
        row(8,Some(9),"loop",None),row(9,Some(8),"gw loop",None)],HashSet::from([1,4]));
    let ids=|q:&str|c.filter(q,false,None).iter().map(|&i|c.items[i].id).collect::<Vec<_>>();
    assert_eq!(ids("gw"),[1,4,5,2,3,8,9]);
    assert_eq!(ids("web"),[1,4,6]);
    // A folder that matches shows what it contains.
    assert_eq!(ids("lab"),[1,4,5,6]);
    let mut rows=c.filter("gw",false,None);
    c.collapse(&mut rows,&HashSet::from([4]));
    assert_eq!(rows.iter().map(|&i|c.items[i].id).collect::<Vec<_>>(),[1,4,2,3,8,9]);
    assert!(ids("nothing").is_empty());
    assert_eq!(ids(""),[1,2,3]);
}

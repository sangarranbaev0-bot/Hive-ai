// Fake Tauri backend for the browser smoke test (tests/ui-smoke.mjs).

window.__calls=[];
window.__TAURI_INTERNALS__ = {
  transformCallback: (cb)=>{ const id=Math.floor(Math.random()*1e9); window['_'+id]=cb; return id },
  metadata:{currentWindow:{label:'main'},currentWebview:{label:'main',windowLabel:'main'}},
  invoke: async (cmd,args)=>{
    window.__calls.push([cmd,args]);
    if(cmd==='status') return {installed:['qwen2.5-3b'],active:'qwen2.5-3b',running:false};
    if(cmd==='chat_search'){const n=Math.floor(Date.now()/1000);return [{id:1,title:'Важный план',effort:3,length:'standard',auto_model:false,persona:null,favorite:true,created:n-500000},{id:2,title:'Сегодняшний вопрос',effort:3,length:'standard',auto_model:false,persona:null,favorite:false,created:n-100},{id:3,title:'Вчера про RAG',effort:3,length:'standard',auto_model:false,persona:null,favorite:false,created:n-100000},{id:4,title:'Неделю назад',effort:3,length:'standard',auto_model:false,persona:null,favorite:false,created:n-400000},{id:5,title:'Старый чат',effort:3,length:'standard',auto_model:false,persona:null,favorite:false,created:n-9000000}];}
    if(cmd==='start_model') return null; if(cmd==='pty_open') return 7; if(cmd==='chat_messages') return [{id:1,role:'user',content:'вопрос',model:null},{id:2,role:'assistant',content:'ответ\n\n| A | B |\n|---|---|\n| 1 | **2** |\n\n[сайт](https://example.com) и [плохая](javascript:alert(1))',model:'m'}]; if(cmd==='chat_context') return [10,100,0];
    if(cmd==='plugin:event|listen') return 1;
    // a brand new chat whose answer never comes (a model that is still loading)
    if(cmd==='chat_create') return 9;
    if(cmd==='chat_send') return new Promise(()=>{});
    if(cmd==='chat_messages'&&args.chatId===9) return [];
    if(cmd==='provider_list'||cmd==='plugin_list') return [];
    if(cmd==='setting_get') return '';
    if(cmd==='project_list') return [{id:1,name:'Сайт',description:'д',root:'/proj',memory:'м',chats:2,open_tasks:1}];
    if(cmd==='project_active') return null;
    if(cmd==='project_tasks') return [{id:1,text:'Шапка',done:false}];
    if(cmd==='project_runs') return [[5,1766200000,'найди баг','supervised']];
    if(cmd==='agent_state') return [false,false,[]];
    if(cmd==='agent_runs') return [];
    if(cmd==='code_current') return '/proj';
    if(cmd==='code_tree') return args.rel===''?[{name:'src',dir:true,size:0},{name:'main.py',dir:false,size:20}]:[{name:'a.js',dir:false,size:5}];
    if(cmd==='code_read') return 'def f():\n    return 1\n';
    if(cmd==='code_write') return null;
    if(cmd==='code_changes') return [{id:1,ts:1766200000,path:'main.py',author:'агент',created:false,added:2,removed:1}];
    if(cmd==='code_change_diff') return ' a\n-b\n+c\n';
    if(cmd==='code_shell') return 'ok\n[код выхода: 0]';
    return null;
  }
};

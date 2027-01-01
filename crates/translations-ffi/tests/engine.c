// SPDX-License-Identifier: Apache-2.0
#include "translations_engine.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define TEXT(s) ((TrBytes){(const uint8_t *)(s), sizeof(s)-1})
#define OK(call) assert((call)==TR_OK)
static TrBytes bytes(const char *s) { return (TrBytes){(const uint8_t *)s,strlen(s)}; }
static int equal(TrBytes a,TrBytes b) {
    return a.len==b.len && (!a.len || !memcmp(a.data,b.data,a.len));
}
static TrBytes read_catalog(const char *path) {
    FILE *f=fopen(path,"rb");
    assert(f && !fseek(f,0,SEEK_END));
    long n=ftell(f);
    assert(n>56);
    rewind(f);
    uint8_t *data=malloc(n);
    assert(data && fread(data,1,n,f)==(size_t)n);
    fclose(f);
    return (TrBytes){data,(size_t)n};
}

static void test(TrBytes data, uint32_t storage, const char *zh, const char *ja) {
    TrEngineConfig cfg={.storage=storage};
    TrEngine *e=NULL;
    OK(tr_engine_create(cfg,data,NULL,0,&e));
    TrOptions o={.source=TEXT("zh-Hans"),.target=TEXT("ja-Jpan-JP")};
    TrPlan *needed=NULL,*plan=NULL;
    TrFault fault;
    assert(tr_engine_resolve(e,&o,&needed,&fault)==TR_NEEDS_INSTALL);
    TrPlanView v;
    TrOptions gu={.source=TEXT("en"),.target=TEXT("gu")};
    TrPlan *zero;
    assert(tr_engine_resolve(e,&gu,&zero,&fault)==TR_NEEDS_INSTALL);
    OK(tr_plan_view(zero,&v));
    static const uint8_t nul_id[]={
        0xcc,0xb0,0x2b,0xcb,0xd2,0x54,0x00,0x2a,0xbf,0x04,0xb6,0x65,0xca,0x12,0x62,0x82,
        0xa6,0x8e,0xca,0x57,0xac,0x2e,0xbe,0xdf,0xca,0x26,0xfd,0x60,0x69,0x87,0x9a,0x5f};
    assert(v.missing_count==1 && !memcmp(v.missing,nul_id,32));
    tr_plan_free(zero);
    OK(tr_plan_view(needed,&v));
    assert(v.missing_count==2 && !v.repair_count);
    static const uint8_t expected[32]={
        0x2f,0x18,0x05,0x44,0xa2,0x0d,0x99,0x10,0x55,0x22,0xe3,0xbf,0xfe,0x42,0xb1,0x32,
        0xda,0x63,0xbd,0x2c,0xca,0x07,0x5e,0x8c,0xc6,0x2e,0x48,0x6e,0x92,0x77,0x13,0xee};
    assert(!memcmp(v.missing,expected,32));
    TrInstall local[]={
        {{v.missing,32},bytes(zh),1,TR_VERIFIED},
        {{v.missing+32,32},bytes(ja),1,TR_VERIFIED}
    };
    TrResult *result=NULL;
    assert(tr_engine_translate(e,needed,TEXT("x"),NULL,&result,&fault)==TR_NEEDS_INSTALL && !result);
    assert(fault.code==TR_NEEDS_INSTALL && fault.stage==TR_ACQUIRE);
    TrInstall damaged[]={local[0],local[1]};
    damaged[0].health=damaged[1].health=TR_DAMAGED;
    TrEngine *broken;
    OK(tr_engine_create(cfg,data,damaged,2,&broken));
    TrPlan *repairs=NULL;
    assert(tr_engine_resolve(broken,&o,&repairs,&fault)==TR_INTEGRITY && !repairs);
    assert(tr_engine_resolve_v2(broken,&o,&repairs,&fault)==TR_INTEGRITY && repairs);
    TrPlanView rv;
    OK(tr_plan_view(repairs,&rv));
    assert(rv.repair_count==2 && !memcmp(rv.repair,v.missing,64));
    assert(!memcmp(fault.content,v.missing,32));
    assert(tr_engine_translate(broken,repairs,TEXT("x"),NULL,&result,&fault)==TR_INTEGRITY && !result);
    assert(fault.code==TR_INTEGRITY && !memcmp(fault.content,v.missing,32));
    uint32_t repair_states[2];
    assert(tr_engine_preload(broken,repairs,NULL,repair_states,&fault)==TR_INTEGRITY);
    assert(fault.code==TR_INTEGRITY && !memcmp(fault.content,v.missing,32));
    tr_plan_free(repairs);
    OK(tr_engine_close_and_wait(broken));
    tr_engine_free(broken);
    local[0].content.len=31;
    assert(tr_engine_update_inventory(e,data,local,2)==TR_INVALID);
    local[0].content.len=32;
    OK(tr_engine_update_inventory(e,data,local,2));
    TrEngineConfig limited={.storage=storage,.budget_enabled=TR_BUDGET_EXPLICIT,.limit=140};
    TrEngine *test;
    OK(tr_engine_create(limited,data,local,2,&test));
    TrPlan *candidate;
    assert(tr_engine_resolve(test,&o,&candidate,&fault)==TR_BUDGET_UNKNOWN && !candidate);
    TrEstimate costs[]={{local[0].content,40,100,5,0},{local[1].content,40,100,5,0}};
    OK(tr_engine_update_costs(test,costs,2));
    OK(tr_engine_resolve(test,&o,&candidate,&fault));
    tr_plan_free(candidate);
    tr_engine_free(test);
    TrEngineConfig auto_budget={.storage=storage,.budget_enabled=TR_BUDGET_AUTO,.limit=512ULL<<20};
    OK(tr_engine_create(auto_budget,data,local,2,&test));
    OK(tr_engine_resolve(test,&o,&candidate,&fault));
    tr_plan_free(candidate);
    tr_engine_free(test);
    limited.estimates=costs;
    limited.count=2;
    OK(tr_engine_create(limited,data,local,2,&test));
    OK(tr_engine_resolve(test,&o,&candidate,&fault));
    tr_plan_free(candidate);
    tr_engine_free(test);
    limited.limit--;
    OK(tr_engine_create(limited,data,local,2,&test));
    assert(tr_engine_resolve(test,&o,&candidate,&fault)==TR_RESOURCE_LIMIT && !candidate);
    tr_engine_free(test);
    OK(tr_engine_resolve(e,&o,&plan,&fault));
    OK(tr_plan_view(plan,&v));
    assert(v.route==TR_PIVOT && v.mode==TR_GUARDED && v.format==TR_NATURAL);
    assert(v.first.tier==TR_BALANCED && equal(v.first.key.content,local[0].content));
    TrBytes truncated={data.data,data.len-1};
    assert(tr_engine_update_inventory(e,truncated,NULL,0)==TR_INVALID_CATALOG);
    TrMemoryStats stats;
    OK(tr_engine_memory_stats(e,&stats));
    assert(!stats.loads);
    TrCatalogList *list;
    OK(tr_engine_list(e,&list));
    TrCatalogView catalog;
    OK(tr_catalog_view(list,&catalog));
    assert(catalog.model_count==117 && catalog.language_count==3245);
    int found=0;
    for(size_t i=0;i<catalog.model_count;i++){
        const TrModelView *row=catalog.models+i;
        if(equal(row->model.key.content,local[0].content)){
            assert(row->health==TR_VERIFIED && !row->resident && row->model.generation==1);
            found++;
        }
    }
    assert(found==1);
    TrOptions bad=o;
    bad.strict=1;
    TrPlan *other;
    assert(tr_engine_resolve(e,&bad,&other,&fault)==TR_INVALID && !other);
    bad=o;
    bad.first=v.second.key;
    assert(tr_engine_resolve(e,&bad,&other,&fault)==TR_INVALID && !other && fault.hop==1);
    TrCancel *cancel;
    OK(tr_cancel_create(&cancel));
    tr_cancel(cancel);
    assert(tr_engine_translate(e,plan,TEXT("x"),cancel,&result,&fault)==TR_CANCELLED && !result);
    tr_cancel_free(cancel);
    OK(tr_engine_translate_batch(e,plan,NULL,0,NULL,&result,NULL));
    assert(!tr_result_count(result));
    tr_result_free(result);
    uint32_t states[2];
    OK(tr_engine_set_idle_cache(e,1,0));
    OK(tr_engine_preload(e,plan,NULL,states,&fault));
    assert(states[0]==TR_SKIPPED && states[1]==TR_SKIPPED);
    OK(tr_engine_set_idle_cache(e,0,0));
    assert(tr_engine_set_max_tasks(e,1,0)==TR_INVALID);
    OK(tr_engine_set_max_tasks(e,1,4));
    OK(tr_engine_set_max_tasks(e,0,0));
    TrBytes dummy=TEXT("x");
    assert(tr_engine_translate_batch(e,plan,&dummy,4097,NULL,&result,&fault)==TR_RESOURCE_LIMIT && !result);
    assert(fault.code==TR_RESOURCE_LIMIT && fault.stage==TR_TOKENIZE);
    OK(tr_engine_preload(e,plan,NULL,states,&fault));
    assert(states[0]==TR_LOADED && states[1]==TR_LOADED);
    OK(tr_engine_preload(e,plan,NULL,states,&fault));
    assert(states[0]==TR_RESIDENT && states[1]==TR_RESIDENT);
    // Even a length above PTRDIFF_MAX is a local rejection. No buffer access.
    TrBytes huge[]={TEXT("明天见。后天好吗？"),{(const uint8_t *)"x",SIZE_MAX},TEXT(" ")};
    TrResult *mixed=NULL;
    TrRows mixed_rows;
    assert(tr_engine_translate_batch(e,plan,huge,3,NULL,&mixed,&fault)==TR_RESOURCE_LIMIT);
    assert(!mixed && fault.input==1 && fault.hop==1);
    OK(tr_engine_translate_batch_detailed(e,plan,huge,3,NULL,&mixed,&fault));
    OK(tr_result_rows(mixed,&mixed_rows));
    assert(mixed_rows.count==3 && mixed_rows.rows[0].status==TR_COMPLETE);
    assert(mixed_rows.rows[1].status==TR_FAILED && mixed_rows.rows[1].fault.code==TR_RESOURCE_LIMIT);
    assert(mixed_rows.rows[1].fault.input==1 && mixed_rows.rows[2].status==TR_COMPLETE);
    tr_result_free(mixed);
    TrBytes inputs[]={TEXT("明天见。后天好吗？"),TEXT("\xff"),TEXT(" ")};
    assert(tr_engine_translate_batch(e,plan,inputs,3,NULL,&result,&fault)==TR_INVALID_UTF8);
    assert(!result && fault.input==1 && fault.hop==1 && fault.stage==TR_TOKENIZE);
    OK(tr_engine_translate_batch_detailed(e,plan,inputs,3,NULL,&result,&fault));
    TrRows rows;
    OK(tr_result_rows(result,&rows));
    assert(rows.count==3 && rows.rows[0].status==TR_COMPLETE && rows.rows[1].status==TR_FAILED);
    assert(rows.rows[1].fault.code==TR_INVALID_UTF8 && rows.rows[1].fault.input==1);
    assert(rows.rows[0].first_stops.len==2 && rows.rows[0].second_stops.data[1]==TR_EOS);
    assert(rows.rows[2].status==TR_COMPLETE && !rows.rows[2].text.len);
    OK(tr_engine_memory_stats(e,&stats));
    assert(stats.loads==2 && stats.resident==2 && stats.results);
    assert((stats.mapped_bytes>0)==(storage==TR_MAPPED));
    TrResult *single;
    OK(tr_engine_translate(e,plan,inputs[0],NULL,&single,&fault));
    TrBytes t;
    OK(tr_result_get(single,0,&t));
    assert(equal(t,TEXT("また明日ね。翌日、いい?")));
    tr_result_free(single);
    TrOptions direct={.source=TEXT("zh"),.target=TEXT("en"),.first=v.first.key};
    OK(tr_engine_resolve(e,&direct,&other,&fault));
    OK(tr_engine_translate(e,other,inputs[0],NULL,&single,&fault));
    OK(tr_result_get(single,0,&t));
    assert(equal(t,TEXT("See you tomorrow. The day after, okay?")));
    tr_result_free(single);
    tr_plan_free(other);
    direct.format=TR_FAITHFUL;
    OK(tr_engine_resolve(e,&direct,&other,&fault));
    OK(tr_engine_translate(e,other,inputs[0],NULL,&single,&fault));
    OK(tr_result_get(single,0,&t));
    assert(equal(t,TEXT("See you tomorrow.The day after, okay?")));
    tr_result_free(single);
    tr_plan_free(other);
    OK(tr_engine_memory_stats(e,&stats));
    assert(stats.loads==2);
    uint32_t state;
    OK(tr_engine_unload(e,v.first.key.content,&state));
    assert(state==TR_RELEASED);
    uint64_t released,deferred;
    OK(tr_engine_trim_memory(e,0,&released,&deferred));
    assert(released && !deferred);
    OK(tr_engine_invalidate(e,v.first.key));
    assert(tr_engine_translate(e,plan,inputs[0],NULL,&single,&fault)==TR_STALE_PLAN && !single);
    assert(tr_engine_resolve(e,&o,&other,&fault)==TR_MODEL_NOT_ALLOWED && !other);
    tr_plan_free(needed);
    tr_plan_free(plan);
    OK(tr_engine_close(e));
    OK(tr_engine_close(e));
    OK(tr_engine_close_and_wait(e));
    assert(tr_engine_resolve(e,&o,&other,&fault)==TR_CLOSED);
    tr_engine_free(e);
    assert(catalog.models[0].model.key.content.len==32);
    tr_catalog_list_free(list);
    OK(tr_result_get(result,0,&t));
    assert(equal(t,rows.rows[0].text) && equal(t,TEXT("また明日ね。翌日、いい?")));
    tr_result_free(result);
}

int main(int argc, char **argv) {
    assert(argc==4 && tr_abi_version()==1);
    TrBytes d=read_catalog(argv[1]);
    test(d,TR_OWNED,argv[2],argv[3]);
    test(d,TR_MAPPED,argv[2],argv[3]);
    free((void *)d.data);
    puts("Engine C ABI: Owned and Mapped passed");
}
